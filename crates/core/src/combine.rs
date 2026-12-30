//! 同じブックの2つの版を1つにするときの、書式などの組み合わせと、変更の移し替え（N7）。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::address::{Axis, Pos};
use crate::book::{Book, EditError, Result};
use crate::chart::Chart;
use crate::extras::SheetExtras;
use crate::layout::Structure;
use crate::sizes::Sizes;
use crate::style::StyleSheet;
use crate::value::{Content, Kept};

/// 両方が違う内容に変えた、セル以外の設定。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Style,
    Merges,
    Filter,
    Frozen,
    Conditions,
    Validations,
    Sizes,
    Charts,
    Notes,
    Tables,
    Print,
    Figures,
    Pivots,
    Names,
}

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Part::Style => "書式",
            Part::Merges => "結合",
            Part::Filter => "フィルター",
            Part::Frozen => "枠の固定",
            Part::Conditions => "条件付き書式",
            Part::Validations => "入力規則",
            Part::Sizes => "列の幅と行の高さ",
            Part::Charts => "グラフ",
            Part::Notes => "コメント",
            Part::Tables => "テーブル",
            Part::Print => "印刷の設定",
            Part::Figures => "画像と図形",
            Part::Pivots => "ピボットテーブル",
            Part::Names => "名前",
        }
    }
}

/// 3つのうちのどれを使うか。両方が違う内容に変えたときは `None`。
fn choose<'a, T: PartialEq + ?Sized>(base: &T, mine: &'a T, theirs: &'a T) -> Option<&'a T> {
    if mine == base || mine == theirs {
        Some(theirs)
    } else if theirs == base {
        Some(mine)
    } else {
        None
    }
}

/// 番号や場所ごとに選ぶ。両方が違う内容に変えた所は、`prefer_mine` に従い、個数を返す。
fn choose_each<K: Ord + Clone, V: PartialEq + Clone>(
    base: &BTreeMap<K, V>,
    mine: &BTreeMap<K, V>,
    theirs: &BTreeMap<K, V>,
    prefer_mine: bool,
) -> (BTreeMap<K, V>, usize) {
    let mut result = theirs.clone();
    let mut clashes = 0;
    let keys: BTreeSet<&K> = base.keys().chain(mine.keys()).collect();
    for key in keys {
        let (old, my, their) = (base.get(key), mine.get(key), theirs.get(key));
        if my == old || my == their {
            continue;
        }
        if their != old {
            clashes += 1;
            if !prefer_mine {
                continue;
            }
        }
        match my {
            Some(value) => result.insert(key.clone(), value.clone()),
            None => result.remove(key),
        };
    }
    (result, clashes)
}

fn combine_styles(
    base: &StyleSheet,
    mine: &StyleSheet,
    theirs: &StyleSheet,
    prefer_mine: bool,
) -> (StyleSheet, usize) {
    if let Some(all) = choose(base, mine, theirs) {
        return (all.clone(), 0);
    }
    let (cells, a) =
        choose_each(base.cell_styles(), mine.cell_styles(), theirs.cell_styles(), prefer_mine);
    let (rows, b) =
        choose_each(base.row_styles(), mine.row_styles(), theirs.row_styles(), prefer_mine);
    let (columns, c) = choose_each(
        base.styled_columns(),
        mine.styled_columns(),
        theirs.styled_columns(),
        prefer_mine,
    );
    (StyleSheet::load(theirs.default_style(), columns, rows, cells), a + b + c)
}

/// 自動で決めた行の高さは、変更に数えない。
fn combine_sizes(base: &Sizes, mine: &Sizes, theirs: &Sizes, prefer_mine: bool) -> (Sizes, usize) {
    let mut result = theirs.clone();
    let mut clashes = 0;
    let widths = |sizes: &Sizes| sizes.set_widths().clone();
    let (all, found) = choose_each(&widths(base), &widths(mine), &widths(theirs), prefer_mine);
    clashes += found;
    let columns: BTreeSet<u32> =
        widths(mine).keys().chain(widths(theirs).keys()).copied().collect();
    for column in columns {
        result.load_width(column, all.get(&column).copied().unwrap_or(theirs.default_width()));
    }
    let manual = |sizes: &Sizes| -> BTreeMap<u32, f32> {
        sizes.manual_rows().iter().map(|row| (*row, sizes.row_height(*row))).collect()
    };
    let (all, found) = choose_each(&manual(base), &manual(mine), &manual(theirs), prefer_mine);
    clashes += found;
    for row in manual(theirs).keys().filter(|row| !all.contains_key(row)) {
        result.load_row(*row, theirs.default_height(), false);
    }
    for (row, height) in all {
        result.load_row(row, height, true);
    }
    for axis in [Axis::Rows, Axis::Columns] {
        let hidden = |sizes: &Sizes| -> BTreeMap<u32, ()> {
            let lines = match axis {
                Axis::Rows => sizes.hidden_rows(),
                Axis::Columns => sizes.hidden_columns(),
            };
            lines.iter().map(|line| (*line, ())).collect()
        };
        // 隠したかどうかは2通りなので、食い違うことはない。
        let (all, _) = choose_each(&hidden(base), &hidden(mine), &hidden(theirs), prefer_mine);
        result.set_hidden(axis, 1, axis.limit(), false);
        for line in all.into_keys() {
            result.set_hidden(axis, line, line, true);
        }
    }
    (result, clashes)
}

/// 1シート分の設定を組み合わせる。両方が違う内容に変えたものは、`prefer_mine` に従って選び、
/// 種類と個数を返す。
pub fn combine_extras(
    base: &SheetExtras,
    mine: &SheetExtras,
    theirs: &SheetExtras,
    prefer_mine: impl Fn(Part) -> bool,
) -> (SheetExtras, Vec<(Part, usize)>) {
    let mut clashes = Vec::new();
    let mut result = theirs.clone();
    let mut note = |part, count| {
        if count > 0 {
            clashes.push((part, count));
        }
    };
    let count;
    (result.style, count) =
        combine_styles(&base.style, &mine.style, &theirs.style, prefer_mine(Part::Style));
    note(Part::Style, count);
    let count;
    (result.sizes, count) =
        combine_sizes(&base.sizes, &mine.sizes, &theirs.sizes, prefer_mine(Part::Sizes));
    note(Part::Sizes, count);
    macro_rules! whole {
        ($field:ident, $part:expr) => {
            result.$field = match choose(&base.$field, &mine.$field, &theirs.$field) {
                Some(value) => value.clone(),
                None => {
                    note($part, 1);
                    let from = if prefer_mine($part) { mine } else { theirs };
                    from.$field.clone()
                }
            };
        };
    }
    whole!(merges, Part::Merges);
    whole!(filter, Part::Filter);
    whole!(frozen, Part::Frozen);
    whole!(conditions, Part::Conditions);
    whole!(validations, Part::Validations);
    whole!(notes, Part::Notes);
    whole!(print, Part::Print);
    // ファイルの中での場所と番号は、中身の違いに数えない。
    let [was, own, other] = [base, mine, theirs].map(|side| {
        side.tables.iter().map(crate::table::Table::without_origin).collect::<Vec<_>>()
    });
    let [figures_was, figures_own, figures_other] = [base, mine, theirs].map(|side| {
        side.figures.iter().map(crate::figure::Figure::without_origin).collect::<Vec<_>>()
    });
    let [pivots_was, pivots_own, pivots_other] = [base, mine, theirs].map(|side| {
        side.pivots.iter().map(crate::pivot::Pivot::without_origin).collect::<Vec<_>>()
    });
    result.pivots = match choose(&pivots_was, &pivots_own, &pivots_other) {
        Some(chosen) if *chosen == pivots_other => theirs.pivots.clone(),
        Some(_) => mine.pivots.clone(),
        None => {
            note(Part::Pivots, 1);
            if prefer_mine(Part::Pivots) { mine } else { theirs }.pivots.clone()
        }
    };
    result.figures = match choose(&figures_was, &figures_own, &figures_other) {
        Some(chosen) if *chosen == figures_other => theirs.figures.clone(),
        Some(_) => mine.figures.clone(),
        None => {
            note(Part::Figures, 1);
            if prefer_mine(Part::Figures) { mine } else { theirs }.figures.clone()
        }
    };
    result.tables = match choose(&was, &own, &other) {
        Some(chosen) if *chosen == other => theirs.tables.clone(),
        Some(_) => mine.tables.clone(),
        None => {
            note(Part::Tables, 1);
            if prefer_mine(Part::Tables) { mine } else { theirs }.tables.clone()
        }
    };
    (result, clashes)
}

/// グラフの一覧を選ぶ。両方が違う内容に変えたときは `None`。
pub fn combine_charts<'a>(
    base: &[Chart],
    mine: &'a [Chart],
    theirs: &'a [Chart],
) -> Option<&'a [Chart]> {
    choose(base, mine, theirs)
}

impl Book {
    /// 開いたばかりのブックの版番号を、`revision` の次から始める。
    /// ほかのブックと入れ替えても、版番号が前のものと重ならない。
    pub fn start_revisions_after(&mut self, revision: u64) {
        self.history.start_after(revision);
        self.tracker.reset(self.sheets.len());
    }

    /// これまでに使った版番号のうち、一番大きいもの。
    pub fn last_revision(&self) -> u64 {
        self.history.next_revision()
    }

    /// ほかのブックで起きた、行・列・シートの構造の変更を、このブックにも当てる。
    pub fn replay(&mut self, change: &Structure) -> Result<()> {
        match change {
            Structure::Insert { sheet, axis, at, count } => self.insert(*sheet, *axis, *at, *count),
            Structure::Delete { sheet, axis, at, count } => self.delete(*sheet, *axis, *at, *count),
            Structure::AddSheet { index, name } => {
                let added = self.add_sheet()?;
                self.rename_sheet(added, name)?;
                self.move_sheet(added, *index)
            }
            Structure::DeleteSheet { index } => self.delete_sheet(*index),
            Structure::RenameSheet { index, name } => self.rename_sheet(*index, name),
            Structure::MoveSheet { from, to } => self.move_sheet(*from, *to),
        }
    }

    /// ほかのブック `from` にあるセルの中身を、このブックの `sheet` に入れられる形にする。
    /// 計算できない数式は、`from` での今の書き方に直す。
    pub fn adopt(
        &self,
        sheet: usize,
        content: &Content,
        from: &Self,
        from_sheet: usize,
        at: Pos,
    ) -> Content {
        let Content::Kept(kept) = content else { return content.clone() };
        let text = from.formula(from_sheet, at).unwrap_or_else(|| kept.text.clone());
        let since = self.journal_len();
        Content::Kept(Arc::new(Kept { text, since, home: sheet, ..(**kept).clone() }))
    }

    /// 1シート分の設定を、まとめて入れ替える。
    pub fn set_extras(
        &mut self,
        sheet: usize,
        label: &'static str,
        extras: SheetExtras,
    ) -> Result<()> {
        if sheet >= self.sheets.len() {
            return Err(EditError::NoSuchSheet);
        }
        self.update_sheet_extras(sheet, label, |now| *now = extras)
    }

    /// グラフを `wanted` に合わせる。変わらないグラフと、置き換えたグラフの番号は残る。
    pub fn set_charts(&mut self, wanted: &[Chart]) -> Result<()> {
        let mut left: Vec<&Chart> = wanted.iter().collect();
        let mut old = Vec::new();
        for entry in self.charts() {
            match left.iter().position(|chart| **chart == entry.chart) {
                Some(found) => {
                    left.remove(found);
                }
                None => old.push(entry.id),
            }
        }
        let mut left = left.into_iter();
        for id in old {
            match left.next() {
                Some(chart) => self.update_chart(id, chart.clone())?,
                None => {
                    self.remove_chart(id)?;
                }
            }
        }
        left.try_for_each(|chart| self.add_chart(chart.clone()).map(drop))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Area;
    use crate::style::StylePatch;
    use crate::{Frozen, Value};

    fn area(text: &str) -> Area {
        Area::parse(text).unwrap()
    }

    fn bold() -> StylePatch {
        StylePatch { bold: Some(true), ..StylePatch::default() }
    }

    fn italic() -> StylePatch {
        StylePatch { italic: Some(true), ..StylePatch::default() }
    }

    #[test]
    fn settings_changed_on_one_side_are_all_kept() {
        let base = Book::new();
        let (mut mine, mut theirs) = (Book::new(), Book::new());
        mine.apply_style(0, area("A1:B2"), &bold()).unwrap();
        mine.set_frozen(0, Frozen::new(1, 0)).unwrap();
        let mut sizes = mine.sizes(0).clone();
        sizes.set_col_width(2, 200.);
        sizes.set_hidden(Axis::Rows, 5, 6, true);
        mine.set_sizes(0, "幅", sizes).unwrap();
        theirs.apply_style(0, area("C3"), &italic()).unwrap();
        theirs.merge_cells(0, area("D1:E1")).unwrap();
        let mut sizes = theirs.sizes(0).clone();
        sizes.set_col_width(3, 50.);
        sizes.set_row_height(9, 60.);
        theirs.set_sizes(0, "幅", sizes).unwrap();

        let (all, clashes) =
            combine_extras(base.extras(0), mine.extras(0), theirs.extras(0), |_| false);
        assert!(clashes.is_empty(), "{clashes:?}");
        assert!(all.style.get(Pos::new(2, 2)).bold && all.style.get(Pos::new(3, 3)).italic);
        assert_eq!(all.frozen, Frozen::new(1, 0));
        assert_eq!(all.merges.all(), [area("D1:E1")]);
        assert_eq!((all.sizes.col_width(2), all.sizes.col_width(3)), (200., 50.));
        assert!(all.sizes.hidden_rows().contains(&5) && all.sizes.is_manual_row(9));
    }

    #[test]
    fn settings_changed_on_both_sides_are_reported_and_follow_the_choice() {
        let base = Book::new();
        let (mut mine, mut theirs) = (Book::new(), Book::new());
        mine.set_frozen(0, Frozen::new(1, 0)).unwrap();
        theirs.set_frozen(0, Frozen::new(2, 0)).unwrap();
        mine.apply_style(0, area("A1"), &bold()).unwrap();
        theirs.apply_style(0, area("A1"), &italic()).unwrap();
        for (pick, rows) in [(true, 1), (false, 2)] {
            let (all, clashes) =
                combine_extras(base.extras(0), mine.extras(0), theirs.extras(0), |_| pick);
            assert_eq!(clashes, [(Part::Style, 1), (Part::Frozen, 1)]);
            assert_eq!(all.frozen.rows, rows);
            assert_eq!(all.style.get(Pos::new(1, 1)).bold, pick);
        }
    }

    #[test]
    fn structures_and_cells_move_to_another_book() {
        let mut mine = Book::new();
        mine.type_text(0, Pos::new(2, 1), "5").unwrap();
        mine.insert(0, Axis::Rows, 1, 2).unwrap();
        let added = mine.add_sheet().unwrap();
        mine.rename_sheet(added, "集計").unwrap();
        mine.move_sheet(added, 0).unwrap();
        mine.type_text(1, Pos::new(1, 1), "=A4*2").unwrap();

        let mut other = Book::new();
        other.start_revisions_after(100);
        other.type_text(0, Pos::new(2, 1), "7").unwrap();
        assert!(other.revision() > 100);
        for change in mine.structures() {
            other.replay(&change).unwrap();
        }
        assert!(other.sheet_names().eq(mine.sheet_names()));
        let at = Pos::new(1, 1);
        let mut cell = mine.cell(1, at);
        cell.content = other.adopt(1, &cell.content, &mine, 1, at);
        other.set_cells(1, "統合", vec![(at, cell)]).unwrap();
        assert_eq!(other.value(1, Pos::new(1, 1)), Value::Number(14.));
    }
}
