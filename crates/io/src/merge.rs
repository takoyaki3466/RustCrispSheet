//! 開いた後にほかで変わったファイルへ保存するときの、セル単位の統合（N7）。
//!
//! 開いたときの内容・自分の内容・相手の内容を、行と列の動きを当てて同じ並びにそろえ、
//! セルごとに比べる。xlsx は相手のファイルに自分の変更を載せる（画面に出ない内容も残すため）。
//! CSV は自分のブックに相手の変更を載せる（書式や数式など、CSV にない内容を失わないため）。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

use rust_crisp_sheet_core::chart::Chart;
use rust_crisp_sheet_core::combine::{Part, combine_charts, combine_extras};
use rust_crisp_sheet_core::layout::Structure;
use rust_crisp_sheet_core::{Axis, Book, Cell, ColumnKind, Content, Pos, Value, format, merged};

use crate::csv::{self, CsvChoice, CsvStyle};
use crate::diff::{self, Difference, collect_selected_rows, hash_row, same_cell};
use crate::error::{Error, Result, Watch};
use crate::file::{Document, Kind, Origin, Stamp, read_file};
use crate::lines::find_moves;

/// 履歴に残す、操作の名前。
pub const LABEL: &str = "統合";
/// 統合できないときに見せる、相手の変更の数の上限。
const SHOWN: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Mine,
    Theirs,
}

/// 両方が違う内容に変えた所。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub sheet: String,
    /// セルの場所。シートの設定なら `None`。
    pub at: Option<Pos>,
    /// セルなら空。設定なら、その名前。
    pub what: String,
    pub before: String,
    pub mine: String,
    pub theirs: String,
}

/// 自動では統合できないわけと、相手の変更。
#[derive(Clone, Debug, PartialEq)]
pub struct Refusal {
    pub reason: String,
    pub theirs: Vec<Difference>,
}

#[derive(Debug)]
pub enum Merged {
    /// 取り込んだ。まだ保存はしていない。
    Done {
        /// 取り込んだ相手の変更の数。
        taken: usize,
        /// 相手の変更で動いた行と列。
        moved: Vec<Structure>,
    },
    /// 選んでもらうことが残っている。何も変えていない。
    Ask(Vec<Conflict>),
    /// 安全に統合できない。何も変えていない。
    Refused(Refusal),
}

/// 途中で分かった、統合できないわけ。
enum Stop {
    Unsafe(String),
    Failed(Error),
}

impl<E: Into<Error>> From<E> for Stop {
    fn from(error: E) -> Self {
        Stop::Failed(error.into())
    }
}

type Step<T> = std::result::Result<T, Stop>;

fn refuse<T>(reason: &str) -> Step<T> {
    Err(Stop::Unsafe(reason.to_owned()))
}

/// 1つのセルの、選んだ後の内容。
struct Settled {
    at: Pos,
    cell: Cell,
    /// 中身を自分から取ったか。
    content_is_mine: bool,
    differs_from_mine: bool,
    differs_from_theirs: bool,
}

impl Document {
    /// ファイルの今の内容を、保存していない内容に取り込む。ファイルは変えない。
    /// `picks` は、両方が変えた所の答え。足りなければ、何も変えずに `Ask` を返す。
    pub fn merge_outside(
        &mut self,
        sheet: usize,
        picks: &[(Conflict, Pick)],
        watch: &Watch,
    ) -> Result<Merged> {
        let path = self.path.clone().ok_or(Error::Unsupported("保存先を選んでください"))?;
        let mut theirs = self.open_theirs(&path, watch)?;
        let Some(origin) = self.origin.clone() else {
            let theirs = diff::compare(&self.book, &theirs.book, SHOWN);
            let reason = "開いたときの内容が残っていないため、比べられません".to_owned();
            return Ok(Merged::Refused(Refusal { reason, theirs }));
        };
        let choice = CsvChoice {
            charset: self.source_style().map(|style| style.charset),
            separator: self.source_style().map(|style| style.separator),
        };
        let open_base = || Self::read(&path, origin.clone(), choice, watch);
        let done = if Kind::of(&path)?.is_text() {
            self.merge_text(sheet, open_base()?.book, &mut theirs, picks, watch)
        } else {
            self.merge_book(open_base()?.book, &mut theirs, picks, watch)
        };
        match done {
            Ok(done) => Ok(done),
            Err(Stop::Failed(error)) => Err(error),
            Err(Stop::Unsafe(reason)) => {
                let now = self.open_theirs(&path, watch)?;
                let theirs = diff::compare(&open_base()?.book, &now.book, SHOWN);
                Ok(Merged::Refused(Refusal { reason, theirs }))
            }
        }
    }

    fn source_style(&self) -> Option<&CsvStyle> {
        self.source.as_ref().map(|source| source.style()).or(self.csv.as_ref())
    }

    /// 今のファイルを開く。ちょうど置き換えている間なら、少し待つ。
    fn open_theirs(&self, path: &Path, watch: &Watch) -> Result<Self> {
        let mut tries = 0;
        let (bytes, modified) = loop {
            match read_file(path) {
                Err(error) if tries < 10 && (error.is_busy() || error.is_missing()) => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                done => break done?,
            }
        };
        let stamp = Stamp::of_bytes(&bytes, modified);
        let origin = if Kind::of(path)?.is_text() {
            Origin::Text(Arc::new(bytes))
        } else {
            Origin::Zip(bytes.into())
        };
        let mut found = Self::read(path, origin.clone(), CsvChoice::default(), watch)?;
        if let (Some(old), Some(new)) = (self.source_style(), found.csv.as_ref()) {
            // 文字コードがはっきりしないときは、今のブックの読み方に合わせる。
            let sure = new.charset.name().starts_with("UTF");
            let charset = if sure { new.charset } else { old.charset };
            if charset != new.charset || old.separator != new.separator {
                let choice = CsvChoice { charset: Some(charset), separator: Some(old.separator) };
                found = Self::read(path, origin, choice, watch)?;
            }
        }
        found.stamp = Some(stamp);
        Ok(found)
    }

    /// xlsx：相手のファイルに、自分の変更を載せる。
    fn merge_book(
        &mut self,
        mut base: Book,
        theirs: &mut Self,
        picks: &[(Conflict, Pick)],
        watch: &Watch,
    ) -> Step<Merged> {
        let names = |book: &Book| book.sheet_names().map(str::to_owned).collect::<Vec<_>>();
        let (old, their_names) = (names(&base), names(&theirs.book));
        // 相手がシートを足しただけなら、番号を読み替えて続けられる。
        let kept: Vec<usize> =
            old.iter().filter_map(|name| theirs.book.sheet_index(name)).collect();
        if kept.len() != old.len() || !kept.is_sorted() {
            return refuse("相手が、シートの名前か並びを変えたか、シートを消しました");
        }
        let added = their_names.len() > old.len();

        let my_moves = if self.traced {
            simplify(self.book.structures())
        } else if names(&self.book) == old {
            let mut trial = Self::read(
                Path::new("base.xlsx"),
                self.origin.clone().ok_or(Error::ChangedOutside)?,
                CsvChoice::default(),
                watch,
            )?;
            let mut all = Vec::new();
            for sheet in 0..old.len() {
                match find_moves(&mut trial.book, sheet, &self.book, sheet) {
                    Some(found) => all.extend(found),
                    None => return refuse("自分の表で、行の順番が大きく変わっています"),
                }
            }
            all
        } else {
            return refuse("自分のブックで、シートの名前か並びが変わっています");
        };
        let line_of = |change: &Structure| match change {
            Structure::Insert { sheet, .. } | Structure::Delete { sheet, .. } => Some(*sheet),
            _ => None,
        };
        let sheets_moved = my_moves.iter().any(|change| line_of(change).is_none());
        if sheets_moved && added {
            return refuse("自分と相手の両方が、シートを足したか動かしました");
        }

        // 自分の側を先にそろえ、相手の行と列の動きを探す。`base` は両方の動きを当てたものにする。
        let mine_changed = |base: &Book, sheet: usize| !same_sheet(base, sheet, &self.book, sheet);
        let mut their_moves = Vec::new();
        let mut reference = Self::read(
            Path::new("base.xlsx"),
            self.origin.clone().ok_or(Error::ChangedOutside)?,
            CsvChoice::default(),
            watch,
        )?
        .book;
        // 自分が変えたセルの数式が、ほかのシートを指していることもある。
        let has_formulas = (0..old.len())
            .any(|sheet| self.book.formulas(sheet).next().is_some() && mine_changed(&base, sheet));
        for (sheet, there) in kept.iter().enumerate() {
            match find_moves(&mut reference, sheet, &theirs.book, *there) {
                Some(found) => their_moves.extend(found),
                None => {
                    let touched = sheets_moved || mine_changed(&base, sheet);
                    if touched || has_formulas {
                        return refuse(
                            "相手が、行を並べ替えたか、行の増減と書き換えを同じ所でしました",
                        );
                    }
                }
            }
            watch.check()?;
        }
        drop(reference);
        if !their_moves.is_empty() {
            let mine: BTreeSet<_> = my_moves.iter().filter_map(line_of).collect();
            if sheets_moved || their_moves.iter().filter_map(line_of).any(|s| mine.contains(&s)) {
                return refuse("自分と相手の両方が、行や列を足したか消しました");
            }
        }

        // 相手の動きを、開いたときの内容と自分の内容の写しに当てる。
        let mut copy = None;
        if !their_moves.is_empty() {
            let bytes = self.write_backup(std::io::Cursor::new(Vec::new()), watch)?.into_inner();
            copy = Some(Self::restored(bytes, watch)?.book);
        }
        // 同じシートの両方の動きは、上で断っている。違うシートなら、当てる順で結果は変わらない。
        for change in &my_moves {
            let there = |sheet: usize| if sheets_moved { sheet } else { kept[sheet] };
            check_removal(change, &base, &theirs.book, &there)?;
            base.replay(change)?;
        }
        theirs.book.start_revisions_after(self.book.last_revision());
        theirs.saved = Some(theirs.book.revision());
        for change in &my_moves {
            theirs.book.replay(&renumber(change, |s| if sheets_moved { s } else { kept[s] }))?;
        }
        if let Some(copy) = &mut copy {
            for change in &their_moves {
                check_removal(change, &base, copy, &|sheet| sheet)?;
                base.replay(change)?;
                copy.replay(change)?;
            }
        }
        let mine = copy.as_ref().unwrap_or(&self.book);
        watch.check()?;

        // そろったので、シートごとに比べる。
        let sheets = names(&base);
        let mut conflicts = Vec::new();
        let mut cells = Vec::new();
        let mut extras = Vec::new();
        let mut taken = 0;
        if mine.sheet_names().count() != sheets.len() {
            return refuse("シートの対応が分かりません");
        }
        for (sheet, name) in sheets.iter().enumerate() {
            let there = if sheets_moved { sheet } else { kept[sheet] };
            let trio = [(&base, sheet), (mine, sheet), (&theirs.book, there)];
            let settled = settle(trio, name, picks, &mut conflicts);
            let picked = |part: Part, count: usize, conflicts: &mut Vec<Conflict>| {
                pick_part(name, part, count, picks, conflicts)
            };
            let parts = [base.extras(sheet), mine.extras(sheet), theirs.book.extras(there)];
            let (_, clashes) = combine_extras(parts[0], parts[1], parts[2], |_| false);
            let chosen: Vec<Part> = clashes
                .iter()
                .filter(|(part, count)| picked(*part, *count, &mut conflicts) == Pick::Mine)
                .map(|(part, _)| *part)
                .collect();
            let (all, _) =
                combine_extras(parts[0], parts[1], parts[2], |part| chosen.contains(&part));
            // 結合に隠れるセルに中身があると、見えないまま残ってしまう。
            if !all.merges.is_empty() {
                let hidden = |cell: &Settled| {
                    cell.cell.content != Content::Empty
                        && merged::origin(&all.merges, cell.at) != cell.at
                };
                if settled.iter().any(hidden) {
                    return refuse("片方が結合したセルの中を、もう片方が書き換えました");
                }
            }
            taken += settled.iter().filter(|cell| cell.differs_from_mine).count();
            cells.push((sheet, there, settled));
            extras.push((there, all));
            watch.check()?;
        }
        theirs.book.match_tables(&mut extras);
        theirs.book.match_figures(&mut extras);
        theirs.book.match_pivots(&mut extras);
        // 相手が途中に足したシートの分だけ、自分の側のグラフのシートの番号を送る。
        let new_sheets: Vec<usize> =
            (0..their_names.len()).filter(|index| added && !kept.contains(index)).collect();
        let charts = |book: &Book, new_sheets: &[usize]| -> Vec<Chart> {
            let mut all: Vec<Chart> =
                book.charts().iter().map(|entry| entry.chart.clone()).collect();
            for chart in &mut all {
                new_sheets.iter().for_each(|index| chart.add_sheet(*index));
            }
            all
        };
        let (base_charts, my_charts, their_charts) =
            (charts(&base, &new_sheets), charts(mine, &new_sheets), charts(&theirs.book, &[]));
        let wanted = match combine_charts(&base_charts, &my_charts, &their_charts) {
            Some(all) => all.to_vec(),
            None => match pick_part("", Part::Charts, 1, picks, &mut conflicts) {
                Pick::Mine => my_charts,
                Pick::Theirs => their_charts,
            },
        };
        let place = |sheet: usize| if sheets_moved { sheet } else { kept[sheet] };
        let (base_names, my_names) = (names_of(&base, place), names_of(mine, place));
        let their_book_names = names_of(&theirs.book, |sheet| sheet);
        // 名前ごとに、片方だけが変えたものは変えたほう、両方が違う内容に変えたものは選ばれたほう。
        let keys: BTreeSet<&NameKey> = my_names.keys().chain(their_book_names.keys()).collect();
        let (mut names, mut clashing) = (Vec::new(), Vec::new());
        for key in keys {
            let (was, own, other) =
                (base_names.get(key), my_names.get(key), their_book_names.get(key));
            if own != was && own != other {
                if other == was { &mut names } else { &mut clashing }.push((key, own, other));
            }
        }
        if !clashing.is_empty()
            && pick_part("", Part::Names, clashing.len(), picks, &mut conflicts) == Pick::Mine
        {
            names.append(&mut clashing);
        }
        if !conflicts.is_empty() {
            return Ok(Merged::Ask(conflicts));
        }

        // ここから先で失敗しても、変わるのは相手のファイルの写しだけ。
        // 名前は、数式より先に付けないと、新しい名前を使う数式が計算できない。
        for ((name, scope), own, other) in names {
            if other.is_some() {
                theirs.book.delete_name(name, *scope)?;
            }
            if let Some(refers) = own
                && let Err(error) = theirs.book.add_name(name, *scope, refers, 0)
            {
                return refuse(&format!("名前「{name}」を合わせられません（{error}）"));
            }
        }
        for (sheet, there, settled) in cells {
            let changes: Vec<(Pos, Cell)> = settled
                .into_iter()
                .filter(|cell| cell.differs_from_theirs)
                .map(|Settled { at, mut cell, content_is_mine, .. }| {
                    if content_is_mine {
                        cell.content = theirs.book.adopt(there, &cell.content, mine, sheet, at);
                    }
                    (at, cell)
                })
                .collect();
            if let Err(error) = theirs.book.set_cells(there, LABEL, changes) {
                return refuse(&format!("自分の変更を、相手のファイルに入れられません（{error}）"));
            }
        }
        for (there, all) in extras {
            theirs.book.set_extras(there, LABEL, all)?;
        }
        theirs.book.set_charts(&wanted)?;
        for (sheet, _) in sheets.iter().enumerate() {
            let there = if sheets_moved { sheet } else { kept[sheet] };
            let kinds: Vec<_> = mine.column_kinds(sheet).collect();
            for (column, kind) in kinds {
                theirs.book.restore_column_kind(there, column, kind);
            }
        }
        theirs.merged = true;
        let moved = their_moves;
        std::mem::swap(self, theirs);
        Ok(Merged::Done { taken, moved })
    }

    /// CSV：自分のブックに、相手の変更を載せる。
    fn merge_text(
        &mut self,
        sheet: usize,
        mut base: Book,
        theirs: &mut Self,
        picks: &[(Conflict, Pick)],
        watch: &Watch,
    ) -> Step<Merged> {
        // 自分の内容も、CSV に書いたときの形にしてから比べる。
        let style = self.csv.clone().ok_or(Error::ChangedOutside)?;
        let mut bytes = Vec::new();
        csv::write(&self.book, sheet, &style, &mut bytes, watch)?;
        let choice = CsvChoice { charset: Some(style.charset), separator: Some(style.separator) };
        let name = base.sheet_names().next().unwrap_or("Sheet1").to_owned();
        let path = self.path.clone().ok_or(Error::ChangedOutside)?;
        let mut mine = Self::read(&path, Origin::Text(Arc::new(bytes)), choice, watch)?.book;

        let read_base = |document: &Self| -> Result<Book> {
            let origin = document.origin.clone().ok_or(Error::ChangedOutside)?;
            let choice = CsvChoice {
                charset: document.source_style().map(|style| style.charset),
                separator: document.source_style().map(|style| style.separator),
            };
            Ok(Self::read(&path, origin, choice, watch)?.book)
        };
        let (mut trial, mut reference) = (read_base(self)?, read_base(self)?);
        let journal = simplify(self.book.structures());
        let simple = self.traced
            && sheet == 0
            && journal.iter().all(|c| {
                matches!(c, Structure::Insert { sheet: 0, .. } | Structure::Delete { sheet: 0, .. })
            });
        let my_moves = if simple {
            journal
        } else {
            match find_moves(&mut trial, 0, &mine, 0) {
                Some(found) => found,
                None => return refuse("自分の表で、行の順番が大きく変わっています"),
            }
        };
        let Some(their_moves) = find_moves(&mut reference, 0, &theirs.book, 0) else {
            return refuse("相手が、行を並べ替えたか、行の増減と書き換えを同じ所でしました");
        };
        if !my_moves.is_empty() && !their_moves.is_empty() {
            return refuse("自分と相手の両方が、行や列を足したか消しました");
        }
        for change in &my_moves {
            check_removal(change, &base, &theirs.book, &|sheet| sheet)?;
            base.replay(change)?;
            theirs.book.replay(change)?;
        }
        for change in &their_moves {
            check_removal(change, &base, &mine, &|sheet| sheet)?;
            base.replay(change)?;
            mine.replay(change)?;
        }

        let mut conflicts = Vec::new();
        let settled =
            settle([(&base, 0), (&mine, 0), (&theirs.book, 0)], &name, picks, &mut conflicts);
        if !conflicts.is_empty() {
            return Ok(Merged::Ask(conflicts));
        }
        let changes: Vec<Settled> =
            settled.into_iter().filter(|cell| cell.differs_from_mine).collect();
        let taken = changes.len();

        // ここから自分のブックを変える。途中で失敗したら、元に戻す。
        let started = self.book.revision();
        let apply = || -> Step<()> {
            for change in &their_moves {
                self.book.replay(&renumber(change, |_| sheet))?;
            }
            let mut cells = Vec::new();
            for Settled { at, cell, .. } in changes {
                if merged::origin(self.book.merges(sheet), at) != at {
                    return refuse("結合したセルの中を、相手が書き換えました");
                }
                cells.push((at, self.read_theirs(sheet, at, cell.content)));
            }
            Ok(self.book.set_cells(sheet, LABEL, cells)?)
        };
        if let Err(stop) = apply() {
            while self.book.revision() != started {
                self.book.undo()?;
            }
            return Err(stop);
        }
        let restyled = self.source.as_ref().is_some_and(|source| *source.style() != style);
        self.stamp = theirs.stamp;
        self.origin = theirs.origin.take();
        self.source = theirs.source.take();
        if !restyled && let Some(style) = theirs.csv.take() {
            self.csv = Some(style);
        }
        // 変えていない欄は、相手のバイト列から書き戻す。自分が列を動かしていなければ、
        // 相手のファイルの列と今の列は同じ番号になる。
        let columns = |change: &Structure| {
            matches!(
                change,
                Structure::Insert { axis: Axis::Columns, .. }
                    | Structure::Delete { axis: Axis::Columns, .. }
            )
        };
        if !my_moves.iter().any(columns) {
            self.book.clear_changes();
        }
        self.base_sheets = self.book.sheet_names().map(str::to_owned).collect();
        self.saved = None;
        self.traced = false;
        self.merged = true;
        let moved = their_moves.iter().map(|change| renumber(change, |_| sheet)).collect();
        Ok(Merged::Done { taken, moved })
    }

    /// 相手の CSV の欄を、今のセルの表示形式と列の型で読む。
    fn read_theirs(&self, sheet: usize, at: Pos, content: Content) -> Cell {
        let old = self.book.cell(sheet, at).format;
        let dated = old.as_deref().is_some_and(format::is_date);
        if let Content::Text(text) = &content
            && (dated || self.book.column_kind(sheet, at.column) != ColumnKind::Auto)
        {
            let read = self.book.read_input(sheet, at, text);
            if !matches!(read.content, Content::Formula(_)) {
                return read;
            }
        }
        Cell { content, format: old }
    }
}

/// すぐ後で元に戻した、行と列の増減を除く。
fn simplify(changes: Vec<Structure>) -> Vec<Structure> {
    let mut kept: Vec<Structure> = Vec::new();
    for change in changes {
        let undone = match (kept.last(), &change) {
            (
                Some(Structure::Insert { sheet, axis, at, count }),
                Structure::Delete { sheet: s, axis: x, at: a, count: c },
            )
            | (
                Some(Structure::Delete { sheet, axis, at, count }),
                Structure::Insert { sheet: s, axis: x, at: a, count: c },
            ) => (sheet, axis, at, count) == (s, x, a, c),
            _ => false,
        };
        if undone {
            kept.pop();
        } else {
            kept.push(change);
        }
    }
    kept
}

/// 行と列の増減の、シートの番号を読み替える。
fn renumber(change: &Structure, to: impl Fn(usize) -> usize) -> Structure {
    match change.clone() {
        Structure::Insert { sheet, axis, at, count } => {
            Structure::Insert { sheet: to(sheet), axis, at, count }
        }
        Structure::Delete { sheet, axis, at, count } => {
            Structure::Delete { sheet: to(sheet), axis, at, count }
        }
        other => other,
    }
}

/// 片方が消す行・列・シートを、もう片方（`other`）が書き換えていれば断る。
fn check_removal(
    change: &Structure,
    base: &Book,
    other: &Book,
    there: &impl Fn(usize) -> usize,
) -> Step<()> {
    let same = match change {
        Structure::Delete { sheet, axis, at, count } => {
            let lines = *at..at.saturating_add(*count);
            lines_of(base, *sheet, *axis, &lines) == lines_of(other, there(*sheet), *axis, &lines)
        }
        Structure::DeleteSheet { index } => same_sheet(base, *index, other, there(*index)),
        _ => true,
    };
    if same {
        Ok(())
    } else {
        refuse("片方が消した行・列・シートを、もう片方が書き換えました")
    }
}

fn lines_of(
    book: &Book,
    sheet: usize,
    axis: Axis,
    lines: &std::ops::Range<u32>,
) -> Vec<(Pos, Cell)> {
    let mut found = Vec::new();
    let rows = if axis == Axis::Rows { lines.clone() } else { 1..Axis::Rows.limit() + 1 };
    book.visit_rows_in(sheet, rows, |row, used| {
        let cells = used.iter().filter(|used| {
            used.cell != Cell::default() && (axis == Axis::Rows || lines.contains(&used.column))
        });
        found.extend(cells.map(|used| (Pos::new(row, used.column), used.cell.clone())));
        true
    });
    found
}

/// セルの内容と設定が同じか。自動で決めた行の高さは比べない。
fn same_sheet(a: &Book, a_sheet: usize, b: &Book, b_sheet: usize) -> bool {
    let (x, y) = (a.extras(a_sheet), b.extras(b_sheet));
    // `x` から `y` への変更を `x` に載せても変わらなければ、変更はない。
    marks(a, a_sheet) == marks(b, b_sheet) && combine_extras(x, y, x, |_| false).0 == *x
}

fn marks(book: &Book, sheet: usize) -> BTreeMap<u32, u128> {
    let mut found = BTreeMap::new();
    book.visit_rows(sheet, |row, used| {
        if let Some(mark) = hash_row(used) {
            found.insert(row, mark);
        }
        true
    });
    found
}

/// 開いたとき・自分・相手の順に渡し、違いのあるセルの、選んだ後の内容を返す。
/// まだ選んでいない所は `conflicts` に足す。
fn settle(
    [base, mine, theirs]: [(&Book, usize); 3],
    name: &str,
    picks: &[(Conflict, Pick)],
    conflicts: &mut Vec<Conflict>,
) -> Vec<Settled> {
    let all = [base, mine, theirs].map(|(book, sheet)| marks(book, sheet));
    let rows: HashSet<u32> = all
        .iter()
        .flat_map(|marks| marks.keys())
        .filter(|row| {
            let [base, mine, theirs] = [0, 1, 2].map(|i| all[i].get(row));
            base != mine || base != theirs
        })
        .copied()
        .collect();
    let last = rows.iter().max().copied().unwrap_or(0);
    let picked =
        [base, mine, theirs].map(|(book, sheet)| collect_selected_rows(book, sheet, &rows, last));
    let mut rows: Vec<u32> = rows.into_iter().collect();
    rows.sort_unstable();
    let empty = Cell::default();
    let mut found = Vec::new();
    for row in rows {
        let cells: [BTreeMap<u32, &Cell>; 3] = [0, 1, 2].map(|i| {
            picked[i]
                .get(&row)
                .into_iter()
                .flatten()
                .map(|(column, cell)| (*column, cell))
                .collect()
        });
        let columns: BTreeSet<u32> = cells.iter().flat_map(|c| c.keys()).copied().collect();
        for column in columns {
            let [b, m, t] = [0, 1, 2].map(|i| cells[i].get(&column).copied().unwrap_or(&empty));
            if same_cell(b, m) && same_cell(b, t) {
                continue;
            }
            let at = Pos::new(row, column);
            let content = |cell: &Cell| Cell { content: cell.content.clone(), format: None };
            let [bc, mc, tc] = [b, m, t].map(content);
            let clash = !same_cell(&bc, &mc) && !same_cell(&bc, &tc) && !same_cell(&mc, &tc);
            let clash =
                clash || (b.format != m.format && b.format != t.format && m.format != t.format);
            let pick = clash.then(|| {
                let conflict = Conflict {
                    sheet: name.to_owned(),
                    at: Some(at),
                    what: String::new(),
                    before: shown(b),
                    mine: shown(m),
                    theirs: shown(t),
                };
                answer(conflict, picks, conflicts)
            });
            let (content_is_mine, format) = match pick {
                Some(Pick::Mine) => (true, &m.format),
                Some(Pick::Theirs) => (false, &t.format),
                None => {
                    (!same_cell(&bc, &mc), if b.format == m.format { &t.format } else { &m.format })
                }
            };
            let from = if content_is_mine { m } else { t };
            let cell = Cell { content: from.content.clone(), format: format.clone() };
            found.push(Settled {
                at,
                content_is_mine,
                differs_from_mine: !same_cell(&cell, m),
                differs_from_theirs: !same_cell(&cell, t),
                cell,
            });
        }
    }
    found
}

/// 答えがあれば返す。なければ `conflicts` に足し、仮に相手のものを使う。
fn answer(conflict: Conflict, picks: &[(Conflict, Pick)], conflicts: &mut Vec<Conflict>) -> Pick {
    match picks.iter().find(|(known, _)| *known == conflict) {
        Some((_, pick)) => *pick,
        None => {
            conflicts.push(conflict);
            Pick::Theirs
        }
    }
}

/// 名前と、使えるシート。
type NameKey = (String, Option<usize>);

/// 変えられる名前と、指すもの。シートの番号は `place` で直す。
fn names_of(book: &Book, place: impl Fn(usize) -> usize) -> BTreeMap<NameKey, String> {
    // 消えた場所を指す名前は、付け直せないので触れない。
    let usable =
        book.name_list().into_iter().filter(|name| name.editable && name.refers != "#REF!");
    usable.map(|name| ((name.name, name.scope.map(&place)), name.refers)).collect()
}

fn pick_part(
    sheet: &str,
    part: Part,
    count: usize,
    picks: &[(Conflict, Pick)],
    conflicts: &mut Vec<Conflict>,
) -> Pick {
    let what = match part {
        Part::Style | Part::Sizes => format!("{}（{count}か所）", part.name()),
        _ => part.name().to_owned(),
    };
    let conflict = Conflict {
        sheet: sheet.to_owned(),
        at: None,
        what,
        before: String::new(),
        mine: String::new(),
        theirs: String::new(),
    };
    answer(conflict, picks, conflicts)
}

/// 選ぶ画面で見せる、セルの内容。
fn shown(cell: &Cell) -> String {
    let format = cell.format.as_deref();
    let text = match &cell.content {
        Content::Empty => "（空）".to_owned(),
        Content::Number(number) => format::display(&Value::Number(*number), format),
        Content::Text(text) => text.clone(),
        Content::Bool(on) => Value::Bool(*on).to_string(),
        Content::Error(kind) => kind.to_string(),
        Content::Formula(text) => text.clone(),
        Content::Kept(kept) => kept.text.clone(),
    };
    match &cell.content {
        // 表示形式で同じに見える数を、見分けられるようにする。
        Content::Number(number) if text != format::plain(*number) => {
            format!("{text}（{}）", format::plain(*number))
        }
        _ => text,
    }
}

/// 相手の変更で動いた後の、セルの場所。消えた行や列なら `None`。
pub fn place_after(moved: &[Structure], sheet: usize, at: Pos) -> Option<Pos> {
    moved.iter().try_fold(at, |at, change| {
        let line = |axis: Axis| if axis == Axis::Rows { at.row } else { at.column };
        let put = |axis: Axis, line: u32| match axis {
            Axis::Rows => Pos::new(line, at.column),
            Axis::Columns => Pos::new(at.row, line),
        };
        match change {
            Structure::Insert { sheet: s, axis, at: from, count }
                if *s == sheet && line(*axis) >= *from =>
            {
                Some(put(*axis, line(*axis) + count)).filter(|at| at.is_valid())
            }
            Structure::Delete { sheet: s, axis, at: from, count }
                if *s == sheet && line(*axis) >= *from =>
            {
                (line(*axis) >= from + count).then(|| put(*axis, line(*axis) - count))
            }
            _ => Some(at),
        }
    })
}
