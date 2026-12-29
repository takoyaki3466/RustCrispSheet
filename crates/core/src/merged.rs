//! 結合したセルを1つのセルとして数える共通処理。

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use crate::book::{Book, Cell};
use crate::layout::Area;
use crate::refs;
use crate::style::{Merges, normalize_area};
use crate::value::{Content, Kept};

/// 論理格子へ展開するセル数の上限。全列・全行のような巨大な範囲でメモリを使い切らないようにする。
const MAX_GRID_CELLS: usize = 500_000;

/// セルを含む結合の左上を返す。結合に含まれなければ `at` をそのまま返す。
pub fn origin(merges: &Merges, at: Pos) -> Pos {
    merges.find(at).map_or(at, |area| area.first)
}

/// セルを含む結合の範囲を返す。結合に含まれなければ1セルの範囲を返す。
pub fn span(merges: &Merges, at: Pos) -> Area {
    merges.find(at).unwrap_or_else(|| Area::cell(at))
}

/// セルの中身を別の場所へ写す。数式は「元の左上→先の左上」の差だけ参照をずらす。
pub fn translate_cell(cell: &Cell, from: Pos, to: Pos) -> Cell {
    let content = match &cell.content {
        Content::Formula(text) => Content::Formula(refs::translate(text, from, to)),
        Content::Kept(kept) => Content::Kept(Arc::new(Kept {
            text: refs::translate(&kept.text, from, to),
            value: kept.value.clone(),
            reason: kept.reason.clone(),
            since: kept.since,
            home: kept.home,
        })),
        other => other.clone(),
    };
    Cell { content, format: cell.format.clone() }
}

/// 範囲を「結合を1つと数えた格子」に直す。各要素は結合の左上（結合がなければそのセル）。
/// 行ごとに結合の形が違う場合は、範囲の先頭から順に、まだ使っていない左上のセルを列の順に数える。
pub fn cell_grid(merges: &Merges, area: Area) -> Vec<Vec<Pos>> {
    cell_grid_visible(merges, area, &BTreeSet::new())
}

/// 隠れた行を除き、範囲を「結合を1つと数えた格子」に直す。
pub fn cell_grid_visible(merges: &Merges, area: Area, hidden: &BTreeSet<u32>) -> Vec<Vec<Pos>> {
    let Some(area) = normalize_area(area) else {
        return Vec::new();
    };
    let local = if merges.is_empty() { Vec::new() } else { merges.intersecting(area) };
    if local.is_empty() {
        let mut grid = Vec::new();
        let mut total = 0usize;
        for row in area.first.row..=area.last.row {
            if hidden.contains(&row) {
                continue;
            }
            let width = (area.last.column - area.first.column + 1) as usize;
            let room = MAX_GRID_CELLS.saturating_sub(total);
            if room == 0 {
                break;
            }
            let take = width.min(room) as u32;
            let end_col = area.first.column + take - 1;
            let row_cells: Vec<Pos> =
                (area.first.column..=end_col).map(|col| Pos::new(row, col)).collect();
            total += row_cells.len();
            grid.push(row_cells);
            if take < width as u32 {
                break;
            }
        }
        return grid;
    }

    let mut seen: BTreeSet<Pos> = BTreeSet::new();
    let mut grid = Vec::new();
    let mut total = 0usize;
    'rows: for row in area.first.row..=area.last.row {
        if hidden.contains(&row) {
            continue;
        }
        let mut row_cells = Vec::new();
        let mut col = area.first.column;
        while col <= area.last.column {
            if total >= MAX_GRID_CELLS {
                if !row_cells.is_empty() {
                    grid.push(row_cells);
                }
                break 'rows;
            }
            let at = Pos::new(row, col);
            let (cell_origin, end_col) = match find_in(&local, at) {
                Some(m) => (m.first, m.last.column),
                None => (at, col),
            };
            if seen.insert(cell_origin) {
                row_cells.push(cell_origin);
                total += 1;
            }
            if end_col >= area.last.column || end_col == MAX_COLUMNS {
                break;
            }
            col = end_col + 1;
        }
        if !row_cells.is_empty() {
            grid.push(row_cells);
        }
    }
    grid
}

/// 貼り付け元の範囲を「結合を1つと数えた格子」として取り出す。
/// 各要素は元の左上の場所と、そのセルの中身。
pub fn source_grid(book: &Book, sheet: usize, area: Area) -> Vec<Vec<(Pos, Cell)>> {
    if book.sheet_names().nth(sheet).is_none() {
        return Vec::new();
    }
    cell_grid(book.merges(sheet), area)
        .into_iter()
        .map(|row| row.into_iter().map(|pos| (pos, book.cell(sheet, pos))).collect())
        .collect()
}

/// 貼り付け元の格子から貼り付け先の格子へ、大きさの違う結合にも1つずつ入れる計画を返す。
/// `source` は貼り付け元の格子で、各要素は元の左上の場所と中身。
/// 数式は「元の左上→先の左上」の差だけ参照をずらす。
pub fn plan_paste(
    book: &Book,
    sheet: usize,
    source: &[Vec<(Pos, Cell)>],
    target: Pos,
    target_area: Option<Area>,
) -> Vec<(Pos, Cell)> {
    if book.sheet_names().nth(sheet).is_none() || source.is_empty() || !target.is_valid() {
        return Vec::new();
    }
    let merges = book.merges(sheet);

    // 貼り付け先の範囲に複数の論理セルが選ばれているときは、その格子へ繰り返して入れる。
    let mut anchor = origin(merges, target);
    if let Some(area) = target_area {
        let Some(norm) = normalize_area(area) else {
            return Vec::new();
        };
        let dst_grid = cell_grid(merges, norm);
        let is_single = dst_grid.len() <= 1 && dst_grid.first().is_none_or(|row| row.len() <= 1);
        if !is_single {
            let mut writes = Vec::new();
            for (r, row_cells) in dst_grid.iter().enumerate() {
                let src_row = &source[r % source.len()];
                if src_row.is_empty() {
                    continue;
                }
                for (c, &dst) in row_cells.iter().enumerate() {
                    let (src_pos, src_cell) = &src_row[c % src_row.len()];
                    writes.push((dst, translate_cell(src_cell, *src_pos, dst)));
                }
            }
            return writes;
        }
        if let Some(&first) = dst_grid.first().and_then(|row| row.first()) {
            anchor = first;
        }
    }

    // 貼り付け先が単一セル（または1つの結合セル）起点のときは、結合を1つと数えて並べる。
    let mut writes = Vec::new();
    let mut seen: BTreeSet<Pos> = BTreeSet::new();
    let mut cur_row = anchor.row;
    let mut bound_col = anchor.column;

    for src_row in source {
        if src_row.is_empty() {
            continue;
        }
        // `anchor.column..=bound_col` に未使用のセルが現れる行まで進める。
        while cur_row <= MAX_ROWS {
            let mut col = anchor.column;
            let mut has_unused = false;
            let mut min_end_row = MAX_ROWS;
            while col <= bound_col {
                let sp = span(merges, Pos::new(cur_row, col));
                if !seen.contains(&sp.first) {
                    has_unused = true;
                    break;
                }
                min_end_row = min_end_row.min(sp.last.row);
                if sp.last.column >= bound_col || sp.last.column == MAX_COLUMNS {
                    break;
                }
                col = sp.last.column + 1;
            }
            if has_unused {
                break;
            }
            if min_end_row >= MAX_ROWS {
                cur_row = MAX_ROWS + 1;
                break;
            }
            cur_row = min_end_row + 1;
        }
        if cur_row > MAX_ROWS {
            break;
        }

        let mut col = anchor.column;
        let mut placed = 0usize;
        while placed < src_row.len() && col <= MAX_COLUMNS {
            let sp = span(merges, Pos::new(cur_row, col));
            if seen.insert(sp.first) {
                let (src_pos, src_cell) = &src_row[placed];
                writes.push((sp.first, translate_cell(src_cell, *src_pos, sp.first)));
                bound_col = bound_col.max(sp.last.column);
                placed += 1;
            }
            if sp.last.column == MAX_COLUMNS {
                break;
            }
            col = sp.last.column + 1;
        }
        if cur_row == MAX_ROWS {
            break;
        }
        cur_row += 1;
    }

    writes
}

fn find_in(merges: &[Area], at: Pos) -> Option<Area> {
    // `merges` は `(first.row, first.column)` の昇順。`first.row <= at.row` の範囲だけ調べる。
    let limit = merges.partition_point(|m| m.first.row <= at.row);
    merges[..limit].iter().copied().find(|m| m.contains(at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Value;

    fn pos(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    fn area(text: &str) -> Area {
        Area::parse(text).unwrap()
    }

    #[test]
    fn paste_two_row_merges_to_two_row_merges_with_formulas() {
        let mut book = Book::new();
        book.merge_cells(0, area("A1:A2")).unwrap();
        book.merge_cells(0, area("B1:B2")).unwrap();
        book.merge_cells(0, area("A3:A4")).unwrap();
        book.merge_cells(0, area("B3:B4")).unwrap();
        book.type_text(0, pos("A1"), "10").unwrap();
        book.type_text(0, pos("B1"), "=A1*2").unwrap();
        book.type_text(0, pos("A3"), "30").unwrap();
        book.type_text(0, pos("B3"), "=A3*2").unwrap();

        book.merge_cells(0, area("D1:D2")).unwrap();
        book.merge_cells(0, area("E1:E2")).unwrap();
        book.merge_cells(0, area("D3:D4")).unwrap();
        book.merge_cells(0, area("E3:E4")).unwrap();

        let src = source_grid(&book, 0, area("A1:B4"));
        assert_eq!(src.len(), 2);
        assert_eq!(src[0].len(), 2);
        assert_eq!(src[1].len(), 2);

        let writes = plan_paste(&book, 0, &src, pos("D1"), None);
        assert_eq!(writes.len(), 4);
        book.set_cells(0, "貼り付け", writes).unwrap();

        assert_eq!(book.value(0, pos("D1")), Value::Number(10.0));
        assert_eq!(book.formula(0, pos("E1")).as_deref(), Some("=D1*2"));
        assert_eq!(book.value(0, pos("E1")), Value::Number(20.0));
        assert_eq!(book.value(0, pos("D3")), Value::Number(30.0));
        assert_eq!(book.formula(0, pos("E3")).as_deref(), Some("=D3*2"));
        assert_eq!(book.value(0, pos("E3")), Value::Number(60.0));
        // 結合の非左上セルは空のまま。
        assert_eq!(book.value(0, pos("D2")), Value::Empty);
        assert_eq!(book.value(0, pos("E2")), Value::Empty);
        assert_eq!(book.value(0, pos("D4")), Value::Empty);
        assert_eq!(book.value(0, pos("E4")), Value::Empty);
    }

    #[test]
    fn paste_single_rows_to_three_row_merges_and_reverse() {
        let mut book = Book::new();
        // 1行ずつの元データ（A1:B2）
        book.type_text(0, pos("A1"), "100").unwrap();
        book.type_text(0, pos("B1"), "=A1+1").unwrap();
        book.type_text(0, pos("A2"), "200").unwrap();
        book.type_text(0, pos("B2"), "=A2+1").unwrap();

        // 貼り付け先は3行結合（D1:D3, E1:E3, D4:D6, E4:E6）
        book.merge_cells(0, area("D1:D3")).unwrap();
        book.merge_cells(0, area("E1:E3")).unwrap();
        book.merge_cells(0, area("D4:D6")).unwrap();
        book.merge_cells(0, area("E4:E6")).unwrap();

        let src_single = source_grid(&book, 0, area("A1:B2"));
        let to_merged = plan_paste(&book, 0, &src_single, pos("D1"), None);
        book.set_cells(0, "貼り付け", to_merged).unwrap();

        assert_eq!(book.value(0, pos("D1")), Value::Number(100.0));
        assert_eq!(book.formula(0, pos("E1")).as_deref(), Some("=D1+1"));
        assert_eq!(book.value(0, pos("E1")), Value::Number(101.0));
        assert_eq!(book.value(0, pos("D4")), Value::Number(200.0));
        assert_eq!(book.formula(0, pos("E4")).as_deref(), Some("=D4+1"));
        assert_eq!(book.value(0, pos("E4")), Value::Number(201.0));
        assert_eq!(book.value(0, pos("D2")), Value::Empty);
        assert_eq!(book.value(0, pos("D5")), Value::Empty);

        // 逆に、3行結合（D1:E6）から結合なし（G1）へ貼る。
        let src_merged = source_grid(&book, 0, area("D1:E6"));
        assert_eq!(src_merged.len(), 2);
        let to_plain = plan_paste(&book, 0, &src_merged, pos("G1"), None);
        book.set_cells(0, "貼り付け", to_plain).unwrap();

        assert_eq!(book.value(0, pos("G1")), Value::Number(100.0));
        assert_eq!(book.formula(0, pos("H1")).as_deref(), Some("=G1+1"));
        assert_eq!(book.value(0, pos("H1")), Value::Number(101.0));
        assert_eq!(book.value(0, pos("G2")), Value::Number(200.0));
        assert_eq!(book.formula(0, pos("H2")).as_deref(), Some("=G2+1"));
        assert_eq!(book.value(0, pos("H2")), Value::Number(201.0));
        assert_eq!(book.value(0, pos("G3")), Value::Empty);
    }

    #[test]
    fn paste_tiles_into_target_area_and_handles_irregular_merges() {
        let mut book = Book::new();
        // 1セルを複数の3行結合へタイル貼り。
        book.type_text(0, pos("A1"), "X").unwrap();
        book.merge_cells(0, area("C1:C3")).unwrap();
        book.merge_cells(0, area("C4:C6")).unwrap();
        let one = source_grid(&book, 0, area("A1"));
        let tiled = plan_paste(&book, 0, &one, pos("C1"), Some(area("C1:C6")));
        assert_eq!(tiled.len(), 2);
        book.set_cells(0, "貼り付け", tiled).unwrap();
        assert_eq!(book.value(0, pos("C1")), Value::Text("X".into()));
        assert_eq!(book.value(0, pos("C4")), Value::Text("X".into()));
        assert_eq!(book.value(0, pos("C2")), Value::Empty);

        // 行ごとに結合の形が違う格子（列Eは2行結合、列Fは1行ずつ）。
        book.merge_cells(0, area("E1:E2")).unwrap();
        book.merge_cells(0, area("E3:E4")).unwrap();
        let grid = cell_grid(book.merges(0), area("E1:F4"));
        assert_eq!(
            grid,
            vec![
                vec![pos("E1"), pos("F1")],
                vec![pos("F2")],
                vec![pos("E3"), pos("F3")],
                vec![pos("F4")],
            ]
        );

        // 不正な引数やシート端でも落ちない。
        assert!(source_grid(&book, 99, area("A1:B2")).is_empty());
        assert!(plan_paste(&book, 99, &one, pos("A1"), None).is_empty());
        assert!(plan_paste(&book, 0, &[], pos("A1"), None).is_empty());
        assert!(plan_paste(&book, 0, &one, Pos::new(0, 1), None).is_empty());
        let edge = plan_paste(&book, 0, &one, Pos::new(MAX_ROWS, MAX_COLUMNS), None);
        assert_eq!(edge.len(), 1);
    }
    #[test]
    fn line_breaks_pasted_into_merges_wrap_the_first_cell() {
        let mut book = Book::new();
        book.type_text(0, pos("A1"), "1行目\n2行目").unwrap();
        book.merge_cells(0, area("C1:C2")).unwrap();
        let src = source_grid(&book, 0, area("A1:A1"));
        let writes = plan_paste(&book, 0, &src, pos("C1"), None);
        book.set_cells(0, "貼り付け", writes).unwrap();
        assert_eq!(book.value(0, pos("C1")), Value::Text("1行目\n2行目".into()));
        assert!(book.style(0).get(pos("C1")).wrap);
        assert_eq!(book.merges(0).all(), &[area("C1:C2")]);
        book.undo().unwrap();
        assert_eq!(book.value(0, pos("C1")), Value::Empty);
        assert!(!book.style(0).get(pos("C1")).wrap);
    }
}
