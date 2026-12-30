//! 同じファイルを2人が変えたときの統合（N7）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use rust_crisp_sheet_core::layout::Structure;
use rust_crisp_sheet_core::style::StylePatch;
use rust_crisp_sheet_core::{Area, Axis, Book, Content, Frozen, Pos, Value};
use rust_crisp_sheet_io::csv::CsvChoice;
use rust_crisp_sheet_io::merge::{Conflict, Merged, Pick, place_after};
use rust_crisp_sheet_io::{Document, Error, Watch};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("te-merge-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn open(path: &Path) -> Document {
    Document::open(path, CsvChoice::default(), &Watch::default()).unwrap()
}

fn at(text: &str) -> Pos {
    Pos::parse(text).unwrap()
}

fn area(text: &str) -> Area {
    Area::parse(text).unwrap()
}

fn put(file: &mut Document, place: &str, text: &str) {
    file.book.type_text(0, at(place), text).unwrap();
}

fn value(file: &Document, place: &str) -> String {
    file.book.value(0, at(place)).to_string()
}

/// 品名、値段、値段の2倍の表。
fn table(path: &Path) {
    let mut file = Document::new();
    for row in 1..=6 {
        put(&mut file, &format!("A{row}"), &format!("品{row}"));
        put(&mut file, &format!("B{row}"), &format!("{}", row * 10));
        put(&mut file, &format!("C{row}"), &format!("=B{row}*2"));
    }
    file.save_as(path, 0, &Watch::default()).unwrap();
}

fn save(file: &mut Document) {
    file.save(0, false, &Watch::default()).unwrap();
}

fn merge(file: &mut Document, picks: &[(Conflict, Pick)]) -> Merged {
    assert!(matches!(file.save(0, false, &Watch::default()), Err(Error::ChangedOutside)));
    file.merge_outside(0, picks, &Watch::default()).unwrap()
}

fn done(merged: Merged) -> usize {
    match merged {
        Merged::Done { taken, .. } => taken,
        other => panic!("統合できない：{other:?}"),
    }
}

fn refused(merged: Merged) -> String {
    match merged {
        Merged::Refused(refusal) => {
            assert!(!refusal.theirs.is_empty());
            refusal.reason
        }
        other => panic!("断るはず：{other:?}"),
    }
}

#[test]
fn different_cells_are_both_kept() {
    let folder = Folder::new("both");
    for name in ["表.xlsx", "表.csv"] {
        let path = folder.0.join(name);
        table(&path);
        let (mut mine, mut theirs) = (open(&path), open(&path));
        let revision = mine.book.last_revision();
        put(&mut mine, "B2", "500");
        put(&mut theirs, "B3", "700");
        put(&mut theirs, "A9", "相手");
        save(&mut theirs);

        assert_eq!(done(merge(&mut mine, &[])), 2);
        assert!(mine.is_changed() && mine.is_merged());
        assert!(mine.book.last_revision() > revision, "版番号が重ならない");
        save(&mut mine);
        assert!(!mine.is_changed() && !mine.is_merged());
        let saved = open(&path);
        assert_eq!(value(&saved, "B2"), "500");
        assert_eq!(value(&saved, "B3"), "700");
        assert_eq!(value(&saved, "A9"), "相手");
        if name.ends_with("xlsx") {
            assert_eq!((value(&saved, "C2"), value(&saved, "C3")), ("1000".into(), "1400".into()));
        }
        // 保存した後は、また普通に続けられる。
        put(&mut mine, "B4", "1");
        save(&mut mine);
        assert_eq!(value(&open(&path), "B4"), "1");
    }
}

#[test]
fn the_same_cell_is_asked_and_follows_the_answer() {
    let folder = Folder::new("ask");
    for name in ["表.xlsx", "表.csv"] {
        for pick in [Pick::Mine, Pick::Theirs] {
            let path = folder.0.join(name);
            table(&path);
            let (mut mine, mut theirs) = (open(&path), open(&path));
            put(&mut mine, "B2", "500");
            put(&mut mine, "B5", "5");
            put(&mut theirs, "B2", "700");
            put(&mut theirs, "B5", "5");
            save(&mut theirs);
            let before = fs::read(&path).unwrap();

            let Merged::Ask(conflicts) = merge(&mut mine, &[]) else {
                panic!("聞いていない")
            };
            // 同じ内容にしたセルは聞かない。
            assert_eq!(conflicts.len(), 1);
            let found = &conflicts[0];
            assert_eq!(found.at, Some(at("B2")));
            assert_eq!((&*found.before, &*found.mine, &*found.theirs), ("20", "500", "700"));
            assert_eq!(value(&mine, "B2"), "500");
            assert_eq!(fs::read(&path).unwrap(), before, "ファイルは変えない");

            let picks = [(found.clone(), pick)];
            done(merge(&mut mine, &picks));
            save(&mut mine);
            let expected = if pick == Pick::Mine { "500" } else { "700" };
            assert_eq!(value(&open(&path), "B2"), expected);

            // 聞いている間に相手がまた変えたら、前の答えは使わない。
            let (mut mine, mut theirs) = (open(&path), open(&path));
            put(&mut mine, "B2", "1");
            put(&mut theirs, "B2", "2");
            save(&mut theirs);
            assert!(matches!(merge(&mut mine, &picks), Merged::Ask(_)));
        }
    }
}

#[test]
fn inserted_rows_on_one_side_move_the_other_side() {
    let folder = Folder::new("rows");
    for name in ["表.xlsx", "表.csv"] {
        // 相手が行を足す。
        let path = folder.0.join(name);
        table(&path);
        let (mut mine, mut theirs) = (open(&path), open(&path));
        put(&mut mine, "B5", "555");
        put(&mut mine, "D1", "=SUM(B1:B6)");
        theirs.book.insert(0, Axis::Rows, 3, 2).unwrap();
        put(&mut theirs, "A3", "新しい品");
        save(&mut theirs);
        let Merged::Done { moved, .. } = merge(&mut mine, &[]) else {
            panic!("統合できない")
        };
        assert_eq!(moved, [Structure::Insert { sheet: 0, axis: Axis::Rows, at: 3, count: 2 }]);
        assert_eq!(place_after(&moved, 0, at("B5")), Some(at("B7")));
        assert_eq!(value(&mine, "A3"), "新しい品");
        assert_eq!(value(&mine, "B7"), "555");
        assert_eq!(mine.book.formula(0, at("D1")).as_deref(), Some("=SUM(B1:B8)"));
        save(&mut mine);
        let saved = open(&path);
        assert_eq!((value(&saved, "A7"), value(&saved, "B7")), ("品5".into(), "555".into()));
        if name.ends_with("xlsx") {
            assert_eq!(saved.book.formula(0, at("C7")).as_deref(), Some("=B7*2"));
        }

        // 自分が行を消す。
        table(&path);
        let (mut mine, mut theirs) = (open(&path), open(&path));
        mine.book.delete(0, Axis::Rows, 1, 2).unwrap();
        put(&mut theirs, "B5", "999");
        save(&mut theirs);
        done(merge(&mut mine, &[]));
        save(&mut mine);
        let saved = open(&path);
        assert_eq!((value(&saved, "A3"), value(&saved, "B3")), ("品5".into(), "999".into()));
        assert_eq!(value(&saved, "A5"), "");
    }
}

#[test]
fn unclear_merges_are_refused_and_change_nothing() {
    let folder = Folder::new("refuse");
    type Edit = fn(&mut Document);
    let cases: [(Edit, Edit); 4] = [
        (
            |mine| mine.book.insert(0, Axis::Rows, 2, 1).unwrap(),
            |theirs| theirs.book.delete(0, Axis::Rows, 4, 1).unwrap(),
        ),
        // 自分が消した行を、相手が書き換えた。
        (|mine| mine.book.delete(0, Axis::Rows, 2, 1).unwrap(), |theirs| put(theirs, "B2", "9")),
        (|mine| put(mine, "B2", "9"), |theirs| theirs.book.delete(0, Axis::Rows, 2, 1).unwrap()),
        // 相手が行を入れ替えた。
        (
            |mine| put(mine, "B2", "9"),
            |theirs| {
                let is_csv = theirs.path().unwrap().extension().unwrap() == "csv";
                for (row, name) in [(2, 5), (5, 2)] {
                    if is_csv {
                        put(theirs, &format!("C{row}"), &format!("{}", name * 20));
                    }
                    put(theirs, &format!("A{row}"), &format!("品{name}"));
                    put(theirs, &format!("B{row}"), &format!("{}", name * 10));
                }
            },
        ),
    ];
    for name in ["表.xlsx", "表.csv"] {
        for (number, (my_edit, their_edit)) in cases.iter().enumerate() {
            let path = folder.0.join(name);
            table(&path);
            let (mut mine, mut theirs) = (open(&path), open(&path));
            my_edit(&mut mine);
            their_edit(&mut theirs);
            save(&mut theirs);
            let (book, disk) = (cells(&mine.book, 0), fs::read(&path).unwrap());
            let reason = refused(merge(&mut mine, &[]));
            assert!(!reason.is_empty(), "{number}");
            assert_eq!(cells(&mine.book, 0), book, "{number}");
            assert_eq!(fs::read(&path).unwrap(), disk, "{number}");
            assert!(mine.is_changed());
        }
    }
}

#[test]
fn formats_and_settings_are_merged_or_asked() {
    let folder = Folder::new("style");
    let path = folder.0.join("表.xlsx");
    table(&path);
    let bold = StylePatch { bold: Some(true), ..StylePatch::default() };
    let italic = StylePatch { italic: Some(true), ..StylePatch::default() };
    let (mut mine, mut theirs) = (open(&path), open(&path));
    mine.book.apply_style(0, area("A1:A2"), &bold).unwrap();
    mine.book.set_frozen(0, Frozen::new(1, 0)).unwrap();
    theirs.book.apply_style(0, area("B1:B2"), &italic).unwrap();
    theirs.book.set_frozen(0, Frozen::new(2, 0)).unwrap();
    theirs.book.add_sheet().unwrap();
    save(&mut theirs);
    let Merged::Ask(conflicts) = merge(&mut mine, &[]) else { panic!("聞いていない") };
    assert_eq!(conflicts.len(), 1);
    assert_eq!((conflicts[0].at, &*conflicts[0].what), (None, "枠の固定"));
    done(merge(&mut mine, &[(conflicts[0].clone(), Pick::Mine)]));
    save(&mut mine);
    let saved = open(&path);
    assert!(saved.book.style(0).get(at("A2")).bold);
    assert!(saved.book.style(0).get(at("B2")).italic);
    assert_eq!(saved.book.frozen(0).rows, 1);
    assert_eq!(saved.book.sheet_names().count(), 2);
}

#[test]
fn csv_keeps_what_the_file_cannot_hold_and_the_other_bytes() {
    let folder = Folder::new("csv");
    let path = folder.0.join("表.csv");
    fs::write(&path, "\"名前\",数\r\n 山田 ,\"001\"\n鈴木,2\r\n\"佐藤\",3\r\n").unwrap();
    let mut mine = open(&path);
    put(&mut mine, "B3", "=1+1");
    put(&mut mine, "B4", "=10+20");
    let bold = StylePatch { bold: Some(true), ..StylePatch::default() };
    mine.book.apply_style(0, area("A1:B1"), &bold).unwrap();
    fs::write(&path, "\"名前\",数\r\n 山田 ,\"002\"\n鈴木,2\r\n\"佐藤\",3\r\n").unwrap();
    // 値が変わらない数式は、変更に数えない。
    assert_eq!(done(merge(&mut mine, &[])), 1);
    assert_eq!(mine.book.formula(0, at("B4")).as_deref(), Some("=10+20"));
    assert!(mine.book.style(0).get(at("A1")).bold);
    assert_eq!(value(&mine, "B2"), "002");
    save(&mut mine);
    assert_eq!(
        fs::read(&path).unwrap(),
        "\"名前\",数\r\n 山田 ,\"002\"\n鈴木,2\r\n\"佐藤\",30\r\n".as_bytes()
    );
    // 取り込んだ変更は、1回の操作として元に戻せる。
    mine.book.undo().unwrap();
    assert_eq!(value(&mine, "B2"), "001");
}

/// 同時に保存しても、どの人の変更も消えない。
#[test]
fn saving_at_the_same_time_loses_nothing() {
    const PEOPLE: u32 = 6;
    const TIMES: u32 = 4;
    let folder = Folder::new("race");
    for name in ["表.xlsx", "表.csv"] {
        let path = folder.0.join(name);
        table(&path);
        std::thread::scope(|scope| {
            for person in 1..=PEOPLE {
                let path = &path;
                scope.spawn(move || {
                    let watch = Watch::default();
                    let mut file = open(path);
                    for turn in 1..=TIMES {
                        let text = format!("{}", person * 100 + turn);
                        file.book.type_text(0, Pos::new(10 + turn, person), &text).unwrap();
                        loop {
                            match file.save(0, false, &watch) {
                                Ok(()) => break,
                                Err(Error::ChangedOutside) => {
                                    done(file.merge_outside(0, &[], &watch).unwrap());
                                }
                                // 置き換えの途中に当たっただけなら、もう一度。
                                Err(error) if error.is_busy() || error.is_missing() => {}
                                Err(error) => panic!("{error}"),
                            }
                        }
                    }
                });
            }
        });
        let saved = open(&path);
        for person in 1..=PEOPLE {
            for turn in 1..=TIMES {
                let found = saved.book.value(0, Pos::new(10 + turn, person));
                assert_eq!(found, Value::Number(f64::from(person * 100 + turn)), "{name}");
            }
        }
        let left: Vec<_> = fs::read_dir(&folder.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with('~'))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

fn cells(book: &Book, sheet: usize) -> BTreeMap<Pos, Content> {
    let mut all = BTreeMap::new();
    book.visit_rows(sheet, |row, used| {
        for item in used.iter().filter(|item| item.cell.content != Content::Empty) {
            all.insert(Pos::new(row, item.column), item.cell.content.clone());
        }
        true
    });
    all
}

/// 乱数。同じ種から同じ並びを作る。
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as u32 % sides
    }
}

/// 2人が別々のセルを乱数で変え、片方は行や列も動かす。
/// 統合した結果を、同じ操作を1つのブックで続けて行ったものと比べる。
#[test]
fn random_edits_match_editing_one_book() {
    let folder = Folder::new("random");
    let refusals = std::thread::scope(|scope| {
        let parts: Vec<_> = (0..8)
            .map(|part| {
                let folder = folder.0.join(format!("{part}"));
                fs::create_dir(&folder).unwrap();
                scope.spawn(move || {
                    let seeds = (1..=80).filter(|seed| seed % 8 == part);
                    seeds.filter(|seed| was_refused(&folder, *seed)).count()
                })
            })
            .collect();
        parts.into_iter().map(|part| part.join().unwrap()).sum::<usize>()
    });
    assert!(refusals < 25, "断りすぎている：{refusals}");
}

/// 1通りを試し、統合を断ったかを返す。
fn was_refused(folder: &Path, seed: u64) -> bool {
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let path = folder.join(if seed.is_multiple_of(2) { "表.xlsx" } else { "表.csv" });
    let is_csv = seed % 2 == 1;
    let mut start = Document::new();
    for row in 1..=12 {
        start.book.type_text(0, Pos::new(row, 1), &format!("行{row}")).unwrap();
        for column in 2..=5 {
            let text = if column == 5 && !is_csv {
                format!("=B{row}+C{row}")
            } else {
                format!("{}", dice.roll(1000))
            };
            start.book.type_text(0, Pos::new(row, column), &text).unwrap();
        }
    }
    start.save_as(&path, 0, &Watch::default()).unwrap();

    // 行と列の動きは片方だけ。セルの変更は、自分が偶数の行、相手が奇数の行。
    let movers = dice.roll(3);
    let mut moves = Vec::new();
    for _ in 0..=dice.roll(2) {
        let axis = if dice.roll(3) == 0 { Axis::Columns } else { Axis::Rows };
        let at = 2 + dice.roll(3) + if axis == Axis::Rows { dice.roll(6) } else { 0 };
        moves.push((axis, at, 1 + dice.roll(2), dice.roll(4) == 0));
    }
    let mut edits = |odd: u32| -> Vec<(Pos, String)> {
        (0..1 + dice.roll(6))
            .map(|_| {
                let at = Pos::new(1 + odd + 2 * dice.roll(8), 2 + dice.roll(3));
                let text = match dice.roll(4) {
                    0 => String::new(),
                    1 => format!("字{}", dice.roll(100)),
                    _ => format!("{}", 1000 + dice.roll(1000)),
                };
                (at, text)
            })
            .collect()
    };
    let (my_edits, their_edits) = (edits(1), edits(0));
    let apply = |book: &mut Book, edits: &[(Pos, String)]| {
        for (at, text) in edits {
            book.type_text(0, *at, text).unwrap();
        }
    };
    let shift = |book: &mut Book| {
        for (axis, at, count, delete) in &moves {
            if *delete {
                // 相手が変えた行を消すと断るので、消すのは表の外にする。
                book.delete(0, *axis, at + 30, *count).unwrap();
            } else {
                book.insert(0, *axis, *at, *count).unwrap();
            }
        }
    };
    let (mut mine, mut theirs) = (open(&path), open(&path));
    let mut one = open(&path);
    apply(&mut mine.book, &my_edits);
    apply(&mut theirs.book, &their_edits);
    apply(&mut one.book, &my_edits);
    apply(&mut one.book, &their_edits);
    match movers {
        1 => shift(&mut mine.book),
        2 => shift(&mut theirs.book),
        _ => {}
    }
    if movers > 0 {
        shift(&mut one.book);
    }
    if !theirs.is_changed() || !mine.is_changed() {
        return false;
    }
    save(&mut theirs);
    if !mine.changed_outside().unwrap() {
        return false;
    }
    let before = cells(&mine.book, 0);
    match mine.merge_outside(0, &[], &Watch::default()).unwrap() {
        Merged::Done { .. } => {
            assert_eq!(cells(&mine.book, 0), cells(&one.book, 0), "種 {seed}");
            save(&mut mine);
            assert_eq!(cells(&open(&path).book, 0), cells(&one.book, 0), "種 {seed}");
        }
        // 相手が増減と書き換えを同じ所でしたときだけ、断ってよい。
        Merged::Refused(refusal) => {
            assert_eq!(movers, 2, "種 {seed}：{}", refusal.reason);
            assert_eq!(cells(&mine.book, 0), before, "種 {seed}");
            return true;
        }
        Merged::Ask(conflicts) => panic!("種 {seed}：食い違いはないはず {conflicts:?}"),
    }
    false
}

#[test]
fn names_added_on_one_side_are_kept() {
    let folder = Folder::new("names");
    let path = folder.0.join("表.xlsx");
    table(&path);
    let (mut mine, mut theirs) = (open(&path), open(&path));
    mine.book.add_name("値段", None, "=B1:B6", 0).unwrap();
    put(&mut mine, "D1", "=SUM(値段)");
    put(&mut theirs, "A1", "相手");
    save(&mut theirs);
    done(merge(&mut mine, &[]));
    assert_eq!((value(&mine, "A1"), value(&mine, "D1")), ("相手".to_owned(), "210".to_owned()));
    save(&mut mine);
    assert_eq!(open(&path).book.name_list()[0].name, "値段");
}

#[test]
fn names_added_on_both_sides_are_all_kept() {
    let folder = Folder::new("names-both");
    let path = folder.0.join("表.xlsx");
    table(&path);
    let (mut mine, mut theirs) = (open(&path), open(&path));
    mine.book.add_name("自分", None, "=B1:B6", 0).unwrap();
    theirs.book.add_name("相手", None, "=A1:A6", 0).unwrap();
    put(&mut theirs, "A1", "相手");
    save(&mut theirs);
    done(merge(&mut mine, &[]));
    let mut names: Vec<String> = mine.book.name_list().into_iter().map(|n| n.name).collect();
    names.sort();
    assert_eq!(names, ["相手", "自分"]);
}

#[test]
fn tables_added_on_both_sides_get_different_names() {
    let folder = Folder::new("tables");
    let path = folder.0.join("a.xlsx");
    let mut file = Document::new();
    file.book.add_sheet().unwrap();
    for sheet in 0..2 {
        for (place, text) in [("A1", "数"), ("A2", "1")] {
            file.book.type_text(sheet, at(place), text).unwrap();
        }
    }
    file.save_as(&path, 0, &Watch::default()).unwrap();
    let (mut mine, mut theirs) = (open(&path), open(&path));
    theirs.book.add_table(0, area("A1:A2"), true).unwrap();
    save(&mut theirs);
    mine.book.add_table(1, area("A1:A2"), true).unwrap();
    done(merge(&mut mine, &[]));
    save(&mut mine);
    let again = open(&path);
    let name = |sheet: usize| again.book.tables(sheet)[0].name.clone();
    assert_eq!((name(0), name(1)), ("テーブル1".to_owned(), "テーブル1_2".to_owned()));
    let id = |sheet: usize| again.book.tables(sheet)[0].id;
    assert_ne!(id(0), id(1));
}
