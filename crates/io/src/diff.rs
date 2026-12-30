//! 2つのブックの、セルの内容の違い（N5・N7）。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use rust_crisp_sheet_core::{Book, Cell, Content, ErrorKind, Pos, Used, Value};

/// 違うセル1つ。片方にしかない行のセルは、もう片方を空とみなす。
#[derive(Clone, Debug, PartialEq)]
pub struct Difference {
    pub sheet: String,
    /// `after` での場所。`after` にない行のものは、`before` での場所。
    pub at: Pos,
    pub before: Cell,
    pub after: Cell,
}

#[derive(Clone, Copy, Debug)]
struct RowDigest {
    row: u32,
    hash: u128,
}

#[derive(Clone, Copy, Debug)]
enum RowPair {
    Both(u32, u32),
    Deleted(u32),
    Inserted(u32),
}

#[derive(Clone, Copy)]
enum Occur {
    Once(usize),
    Many,
}

pub(crate) struct RowHash {
    a: u64,
    b: u64,
}

impl RowHash {
    pub(crate) fn new() -> Self {
        Self { a: 0xcbf2_9ce4_8422_2325, b: 0x9e37_79b9_7f4a_7c15 }
    }

    pub(crate) fn write_u8(&mut self, byte: u8) {
        self.a ^= u64::from(byte);
        self.a = self.a.wrapping_mul(0x0000_0100_0000_01b3);
        self.b = self.b.rotate_left(7) ^ u64::from(byte).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        self.b = self.b.wrapping_mul(0x94d0_49bb_1331_11eb);
    }

    fn write_u32(&mut self, value: u32) {
        self.write_bytes(&value.to_le_bytes());
    }

    fn write_u64(&mut self, value: u64) {
        self.write_bytes(&value.to_le_bytes());
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u8(byte);
        }
    }

    fn write_str(&mut self, text: &str) {
        self.write_u64(text.len() as u64);
        self.write_bytes(text.as_bytes());
    }

    fn write_error(&mut self, kind: ErrorKind) {
        let tag = match kind {
            ErrorKind::Div => 1,
            ErrorKind::Name => 2,
            ErrorKind::Value => 3,
            ErrorKind::Ref => 4,
            ErrorKind::Na => 5,
            ErrorKind::Num => 6,
            ErrorKind::Null => 7,
            ErrorKind::Spill => 8,
            ErrorKind::Calc => 9,
            ErrorKind::Circ => 10,
            ErrorKind::NImpl => 11,
            ErrorKind::Cancelled => 12,
            _ => 0,
        };
        self.write_u8(tag);
        if tag == 0 {
            self.write_str(&kind.to_string());
        }
    }

    pub(crate) fn write_value(&mut self, value: &Value) {
        match value {
            Value::Empty => self.write_u8(0),
            Value::Number(number) => {
                self.write_u8(1);
                self.write_u64(canonical_f64_bits(*number));
            }
            Value::Text(text) => {
                self.write_u8(2);
                self.write_str(text);
            }
            Value::Bool(on) => {
                self.write_u8(3);
                self.write_u8(u8::from(*on));
            }
            Value::Error(kind) => {
                self.write_u8(4);
                self.write_error(*kind);
            }
        }
    }

    fn write_cell(&mut self, cell: &Cell) {
        match &cell.content {
            Content::Empty => self.write_u8(0),
            Content::Number(number) => {
                self.write_u8(1);
                self.write_u64(canonical_f64_bits(*number));
            }
            Content::Text(text) => {
                self.write_u8(2);
                self.write_str(text);
            }
            Content::Bool(on) => {
                self.write_u8(3);
                self.write_u8(u8::from(*on));
            }
            Content::Error(kind) => {
                self.write_u8(4);
                self.write_error(*kind);
            }
            Content::Formula(text) => {
                self.write_u8(5);
                self.write_str(text);
            }
            Content::Kept(kept) => {
                self.write_u8(6);
                self.write_str(&kept.text);
                self.write_value(&kept.value);
                self.write_str(&kept.reason);
            }
        }
        match &cell.format {
            None => self.write_u8(0),
            Some(format) => {
                self.write_u8(1);
                self.write_str(format);
            }
        }
    }

    pub(crate) fn finish(self) -> u128 {
        (u128::from(self.a) << 64) | u128::from(self.b)
    }
}

fn canonical_f64_bits(number: f64) -> u64 {
    if number == 0.0 {
        0.0f64.to_bits()
    } else if number.is_nan() {
        f64::NAN.to_bits()
    } else {
        number.to_bits()
    }
}

fn same_number(a: f64, b: f64) -> bool {
    a == b || (a.is_nan() && b.is_nan())
}

fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => same_number(*x, *y),
        _ => a == b,
    }
}

pub(crate) fn same_cell(a: &Cell, b: &Cell) -> bool {
    if a.format != b.format {
        return false;
    }
    match (&a.content, &b.content) {
        (Content::Number(x), Content::Number(y)) => same_number(*x, *y),
        (Content::Kept(x), Content::Kept(y)) => {
            x.text == y.text && x.reason == y.reason && same_value(&x.value, &y.value)
        }
        _ => a.content == b.content,
    }
}

pub(crate) fn hash_row(used: &[Used]) -> Option<u128> {
    let mut hasher = RowHash::new();
    let mut non_empty = false;
    for item in used {
        if item.cell == Cell::default() {
            continue;
        }
        non_empty = true;
        hasher.write_u32(item.column);
        hasher.write_cell(&item.cell);
    }
    non_empty.then(|| hasher.finish())
}

/// `before` から `after` への違い。多すぎるときは `limit` 個で止める。
pub fn compare(before: &Book, after: &Book, limit: usize) -> Vec<Difference> {
    if limit == 0 {
        return Vec::new();
    }
    let before_names: Vec<(usize, String)> =
        before.sheet_names().enumerate().map(|(i, name)| (i, name.to_owned())).collect();
    let mut before_by_lower: HashMap<String, usize> = HashMap::with_capacity(before_names.len());
    for (index, name) in &before_names {
        before_by_lower.entry(name.to_lowercase()).or_insert(*index);
    }

    let mut matched_before = vec![false; before_names.len()];
    let mut diffs = Vec::new();

    for (after_idx, after_name) in after.sheet_names().enumerate() {
        if diffs.len() >= limit {
            break;
        }
        if let Some(&before_idx) = before_by_lower.get(&after_name.to_lowercase()) {
            matched_before[before_idx] = true;
            compare_sheet(before, before_idx, after, after_idx, after_name, limit, &mut diffs);
        } else {
            emit_whole_sheet(after, after_idx, after_name, true, limit, &mut diffs);
        }
    }

    for (before_idx, before_name) in &before_names {
        if diffs.len() >= limit {
            break;
        }
        if !matched_before[*before_idx] {
            emit_whole_sheet(before, *before_idx, before_name, false, limit, &mut diffs);
        }
    }

    diffs
}

fn emit_whole_sheet(
    book: &Book,
    sheet: usize,
    name: &str,
    inserted: bool,
    limit: usize,
    diffs: &mut Vec<Difference>,
) {
    book.visit_rows(sheet, |row, used| {
        for item in used {
            if item.cell == Cell::default() {
                continue;
            }
            if diffs.len() >= limit {
                return false;
            }
            let (before, after) = if inserted {
                (Cell::default(), item.cell.clone())
            } else {
                (item.cell.clone(), Cell::default())
            };
            diffs.push(Difference {
                sheet: name.to_owned(),
                at: Pos::new(row, item.column),
                before,
                after,
            });
        }
        diffs.len() < limit
    });
}

fn collect_digests(book: &Book, sheet: usize) -> Vec<RowDigest> {
    let mut digests = Vec::new();
    book.visit_rows(sheet, |row, used| {
        if let Some(hash) = hash_row(used) {
            digests.push(RowDigest { row, hash });
        }
        true
    });
    digests
}

fn compare_sheet(
    before: &Book,
    before_sheet: usize,
    after: &Book,
    after_sheet: usize,
    sheet_name: &str,
    limit: usize,
    diffs: &mut Vec<Difference>,
) {
    let before_rows = collect_digests(before, before_sheet);
    let after_rows = collect_digests(after, after_sheet);
    let pairs = align_rows(&before_rows, &after_rows);
    if pairs.is_empty() {
        return;
    }

    let mut offset = 0;
    while offset < pairs.len() && diffs.len() < limit {
        let remaining = limit - diffs.len();
        let take = remaining.min(pairs.len() - offset);
        let batch = &pairs[offset..offset + take];
        offset += take;

        let mut want_before = HashSet::new();
        let mut max_before = 0u32;
        let mut want_after = HashSet::new();
        let mut max_after = 0u32;
        for &pair in batch {
            match pair {
                RowPair::Both(b, a) => {
                    want_before.insert(b);
                    max_before = max_before.max(b);
                    want_after.insert(a);
                    max_after = max_after.max(a);
                }
                RowPair::Deleted(b) => {
                    want_before.insert(b);
                    max_before = max_before.max(b);
                }
                RowPair::Inserted(a) => {
                    want_after.insert(a);
                    max_after = max_after.max(a);
                }
            }
        }

        let before_cells = collect_selected_rows(before, before_sheet, &want_before, max_before);
        let after_cells = collect_selected_rows(after, after_sheet, &want_after, max_after);

        let empty: &[(u32, Cell)] = &[];
        for &pair in batch {
            if diffs.len() >= limit {
                break;
            }
            match pair {
                RowPair::Both(b_row, a_row) => {
                    let b_slice = before_cells.get(&b_row).map_or(empty, Vec::as_slice);
                    let a_slice = after_cells.get(&a_row).map_or(empty, Vec::as_slice);
                    diff_row_cells(sheet_name, a_row, b_slice, a_slice, limit, diffs);
                }
                RowPair::Deleted(b_row) => {
                    if let Some(cells) = before_cells.get(&b_row) {
                        for (col, cell) in cells {
                            if diffs.len() >= limit {
                                break;
                            }
                            diffs.push(Difference {
                                sheet: sheet_name.to_owned(),
                                at: Pos::new(b_row, *col),
                                before: cell.clone(),
                                after: Cell::default(),
                            });
                        }
                    }
                }
                RowPair::Inserted(a_row) => {
                    if let Some(cells) = after_cells.get(&a_row) {
                        for (col, cell) in cells {
                            if diffs.len() >= limit {
                                break;
                            }
                            diffs.push(Difference {
                                sheet: sheet_name.to_owned(),
                                at: Pos::new(a_row, *col),
                                before: Cell::default(),
                                after: cell.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn collect_selected_rows(
    book: &Book,
    sheet: usize,
    wanted: &HashSet<u32>,
    max_row: u32,
) -> HashMap<u32, Vec<(u32, Cell)>> {
    let mut rows = HashMap::with_capacity(wanted.len());
    if wanted.is_empty() {
        return rows;
    }
    book.visit_rows(sheet, |row, used| {
        if row > max_row {
            return false;
        }
        if wanted.contains(&row) {
            let cells: Vec<(u32, Cell)> = used
                .iter()
                .filter(|item| item.cell != Cell::default())
                .map(|item| (item.column, item.cell.clone()))
                .collect();
            if !cells.is_empty() {
                rows.insert(row, cells);
            }
        }
        rows.len() < wanted.len()
    });
    rows
}

fn diff_row_cells(
    sheet: &str,
    row: u32,
    before: &[(u32, Cell)],
    after: &[(u32, Cell)],
    limit: usize,
    diffs: &mut Vec<Difference>,
) {
    let mut i = 0;
    let mut j = 0;
    while (i < before.len() || j < after.len()) && diffs.len() < limit {
        match (before.get(i), after.get(j)) {
            (Some((b_col, b_cell)), Some((a_col, a_cell))) => match b_col.cmp(a_col) {
                Ordering::Equal => {
                    if !same_cell(b_cell, a_cell) {
                        diffs.push(Difference {
                            sheet: sheet.to_owned(),
                            at: Pos::new(row, *a_col),
                            before: b_cell.clone(),
                            after: a_cell.clone(),
                        });
                    }
                    i += 1;
                    j += 1;
                }
                Ordering::Less => {
                    diffs.push(Difference {
                        sheet: sheet.to_owned(),
                        at: Pos::new(row, *b_col),
                        before: b_cell.clone(),
                        after: Cell::default(),
                    });
                    i += 1;
                }
                Ordering::Greater => {
                    diffs.push(Difference {
                        sheet: sheet.to_owned(),
                        at: Pos::new(row, *a_col),
                        before: Cell::default(),
                        after: a_cell.clone(),
                    });
                    j += 1;
                }
            },
            (Some((b_col, b_cell)), None) => {
                diffs.push(Difference {
                    sheet: sheet.to_owned(),
                    at: Pos::new(row, *b_col),
                    before: b_cell.clone(),
                    after: Cell::default(),
                });
                i += 1;
            }
            (None, Some((a_col, a_cell))) => {
                diffs.push(Difference {
                    sheet: sheet.to_owned(),
                    at: Pos::new(row, *a_col),
                    before: Cell::default(),
                    after: a_cell.clone(),
                });
                j += 1;
            }
            (None, None) => break,
        }
    }
}

/// 前後の同じ行を合わせて削り、間はユニークに一致する行を目印にして分割する。
fn align_rows(before: &[RowDigest], after: &[RowDigest]) -> Vec<RowPair> {
    let mut out = Vec::new();
    let mut stack: Vec<(Range<usize>, Range<usize>)> = vec![(0..before.len(), 0..after.len())];
    let mut budget = before.len().saturating_add(after.len()).saturating_mul(8).max(64);

    while let Some((b_range, a_range)) = stack.pop() {
        let mut b_start = b_range.start;
        let mut b_end = b_range.end;
        let mut a_start = a_range.start;
        let mut a_end = a_range.end;

        while b_start < b_end && a_start < a_end && before[b_start].hash == after[a_start].hash {
            b_start += 1;
            a_start += 1;
        }
        while b_start < b_end && a_start < a_end && before[b_end - 1].hash == after[a_end - 1].hash
        {
            b_end -= 1;
            a_end -= 1;
        }

        if b_start == b_end {
            for item in &after[a_start..a_end] {
                out.push(RowPair::Inserted(item.row));
            }
            continue;
        }
        if a_start == a_end {
            for item in &before[b_start..b_end] {
                out.push(RowPair::Deleted(item.row));
            }
            continue;
        }

        let work = (b_end - b_start) + (a_end - a_start);
        if work <= budget {
            budget -= work;
            let anchors = unique_anchors(before, b_start..b_end, after, a_start..a_end);
            let lis = longest_increasing(&anchors);
            if !lis.is_empty() {
                // スタックから先頭順に処理できるよう、後ろの区間から積む。
                let mut cur_b_end = b_end;
                let mut cur_a_end = a_end;
                for &(b_idx, a_idx) in lis.iter().rev() {
                    if b_idx + 1 < cur_b_end || a_idx + 1 < cur_a_end {
                        stack.push((b_idx + 1..cur_b_end, a_idx + 1..cur_a_end));
                    }
                    cur_b_end = b_idx;
                    cur_a_end = a_idx;
                }
                if b_start < cur_b_end || a_start < cur_a_end {
                    stack.push((b_start..cur_b_end, a_start..cur_a_end));
                }
                continue;
            }
        }

        align_leaf(&before[b_start..b_end], &after[a_start..a_end], &mut out);
    }

    out
}

fn unique_anchors(
    before: &[RowDigest],
    b_range: Range<usize>,
    after: &[RowDigest],
    a_range: Range<usize>,
) -> Vec<(usize, usize)> {
    let mut b_seen: HashMap<u128, Occur> = HashMap::with_capacity(b_range.len());
    for (offset, item) in before[b_range.clone()].iter().enumerate() {
        let idx = b_range.start + offset;
        b_seen.entry(item.hash).and_modify(|v| *v = Occur::Many).or_insert(Occur::Once(idx));
    }
    let mut a_seen: HashMap<u128, Occur> = HashMap::new();
    for (offset, item) in after[a_range.clone()].iter().enumerate() {
        if matches!(b_seen.get(&item.hash), Some(Occur::Once(_))) {
            let idx = a_range.start + offset;
            a_seen.entry(item.hash).and_modify(|v| *v = Occur::Many).or_insert(Occur::Once(idx));
        }
    }
    let mut anchors = Vec::new();
    for item in &before[b_range] {
        if let (Some(Occur::Once(b_idx)), Some(Occur::Once(a_idx))) =
            (b_seen.get(&item.hash), a_seen.get(&item.hash))
        {
            anchors.push((*b_idx, *a_idx));
        }
    }
    anchors
}

pub(crate) fn longest_increasing(anchors: &[(usize, usize)]) -> Vec<(usize, usize)> {
    if anchors.is_empty() {
        return Vec::new();
    }
    let mut tails: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = vec![None; anchors.len()];
    for (idx, &(_, a_idx)) in anchors.iter().enumerate() {
        let pos = tails.partition_point(|&tail| anchors[tail].1 < a_idx);
        if pos > 0 {
            prev[idx] = Some(tails[pos - 1]);
        }
        if pos == tails.len() {
            tails.push(idx);
        } else {
            tails[pos] = idx;
        }
    }
    let mut out = Vec::with_capacity(tails.len());
    let mut cur = tails.last().copied();
    while let Some(idx) = cur {
        out.push(anchors[idx]);
        cur = prev[idx];
    }
    out.reverse();
    out
}

fn align_leaf(before: &[RowDigest], after: &[RowDigest], out: &mut Vec<RowPair>) {
    const WINDOW: usize = 64;
    let mut i = 0;
    let mut j = 0;
    while i < before.len() && j < after.len() {
        if before[i].hash == after[j].hash {
            i += 1;
            j += 1;
            continue;
        }
        let max_d = WINDOW.min((before.len() - i).max(after.len() - j));
        let mut matched = false;
        for d in 1..=max_d {
            if i + d < before.len() && before[i + d].hash == after[j].hash {
                for item in &before[i..i + d] {
                    out.push(RowPair::Deleted(item.row));
                }
                i += d;
                matched = true;
                break;
            }
            if j + d < after.len() && before[i].hash == after[j + d].hash {
                for item in &after[j..j + d] {
                    out.push(RowPair::Inserted(item.row));
                }
                j += d;
                matched = true;
                break;
            }
        }
        if !matched {
            out.push(RowPair::Both(before[i].row, after[j].row));
            i += 1;
            j += 1;
        }
    }
    for item in &before[i..] {
        out.push(RowPair::Deleted(item.row));
    }
    for item in &after[j..] {
        out.push(RowPair::Inserted(item.row));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_crisp_sheet_core::Axis;

    fn pos(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    fn book_with(cells: &[(&str, &str)]) -> Book {
        let mut book = Book::new();
        for (at, text) in cells {
            book.type_text(0, pos(at), text).unwrap();
        }
        book
    }

    #[test]
    fn identical_books_have_no_differences() {
        let before = book_with(&[("A1", "10"), ("B1", "=A1*2"), ("A2", "hello")]);
        let after = book_with(&[("A1", "10"), ("B1", "=A1*2"), ("A2", "hello")]);
        assert!(compare(&before, &after, 100).is_empty());
    }

    #[test]
    fn single_cell_diff_ignores_formula_result_changes() {
        let before = book_with(&[("A1", "10"), ("B1", "=A1*2")]);
        let after = book_with(&[("A1", "20"), ("B1", "=A1*2")]);
        // B1 は計算結果が 20 -> 40 に変わるが、数式の文字列は同じなので出ない。
        let diffs = compare(&before, &after, 100);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].sheet, "Sheet1");
        assert_eq!(diffs[0].at, pos("A1"));
        assert_eq!(diffs[0].before, Cell::from(Content::Number(10.0)));
        assert_eq!(diffs[0].after, Cell::from(Content::Number(20.0)));
    }

    #[test]
    fn row_insertions_and_deletions_align_shifted_rows() {
        let before = book_with(&[
            ("A1", "row1"),
            ("A2", "row2"),
            ("A3", "row3"),
            ("A4", "row4"),
            ("A5", "row5"),
        ]);
        let mut after = book_with(&[
            ("A1", "row1"),
            ("A2", "row2"),
            ("A3", "row3"),
            ("A4", "row4"),
            ("A5", "row5"),
        ]);
        // 行2を消し、行4（元 row5 の前）に新しい行を挿入し、元 row3 を変える。
        after.delete(0, Axis::Rows, 2, 1).unwrap();
        after.type_text(0, pos("A2"), "row3-edited").unwrap();
        after.insert(0, Axis::Rows, 4, 1).unwrap();
        after.type_text(0, pos("A4"), "inserted").unwrap();

        // after の内容：1:row1, 2:row3-edited, 3:row4, 4:inserted, 5:row5
        let diffs = compare(&before, &after, 100);
        // row1, row4, row5 は一致して出ない。
        assert_eq!(diffs.len(), 3);
        assert_eq!(
            diffs[0],
            Difference {
                sheet: "Sheet1".into(),
                at: pos("A2"),
                before: Cell::from(Content::Text("row2".into())),
                after: Cell::from(Content::Text("row3-edited".into())),
            }
        );
        // row3 は消えた扱い、inserted は増えた扱いになるか、row2 削除 + row3 変更になる。
        // ここでは row4 と row5 がアンカーになり、先頭 row1 の間の [row2, row3] vs [row3-edited] は
        // 2件の差分、後ろの [inserted] が1件の差分、合計3件に収まる。
        assert_eq!(diffs[2].at, pos("A4"));
        assert_eq!(diffs[2].before, Cell::default());
        assert_eq!(diffs[2].after, Cell::from(Content::Text("inserted".into())));

        // 単純な1行挿入だけでは、増えた1行だけが出る。
        let mut inserted = book_with(&[("A1", "a"), ("A2", "b"), ("A3", "c")]);
        inserted.insert(0, Axis::Rows, 2, 1).unwrap();
        inserted.type_text(0, pos("A2"), "new").unwrap();
        let base = book_with(&[("A1", "a"), ("A2", "b"), ("A3", "c")]);
        let diffs = compare(&base, &inserted, 100);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].at, pos("A2"));
        assert_eq!(diffs[0].before, Cell::default());
        assert_eq!(diffs[0].after, Cell::from(Content::Text("new".into())));

        // 単純な1行削除だけでは、消えた1行だけが出る。
        let mut deleted = book_with(&[("A1", "a"), ("A2", "b"), ("A3", "c")]);
        deleted.delete(0, Axis::Rows, 2, 1).unwrap();
        let diffs = compare(&base, &deleted, 100);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].at, pos("A2"));
        assert_eq!(diffs[0].before, Cell::from(Content::Text("b".into())));
        assert_eq!(diffs[0].after, Cell::default());
    }

    #[test]
    fn added_and_removed_sheets_and_limit() {
        let before = book_with(&[("A1", "same")]);
        let mut after = book_with(&[("A1", "same")]);
        let s2 = after.add_sheet().unwrap();
        after.rename_sheet(s2, "Extra").unwrap();
        after.type_text(s2, pos("A1"), "x").unwrap();
        after.type_text(s2, pos("B2"), "y").unwrap();

        let diffs = compare(&before, &after, 100);
        assert_eq!(diffs.len(), 2);
        assert_eq!(diffs[0].sheet, "Extra");
        assert_eq!(diffs[0].at, pos("A1"));
        assert_eq!(diffs[0].before, Cell::default());
        assert_eq!(diffs[0].after, Cell::from(Content::Text("x".into())));
        assert_eq!(diffs[1].at, pos("B2"));

        // 逆向き（シート削除）も、消えたセルが before として出る。
        let rev = compare(&after, &before, 100);
        assert_eq!(rev.len(), 2);
        assert_eq!(rev[0].sheet, "Extra");
        assert_eq!(rev[0].before, Cell::from(Content::Text("x".into())));
        assert_eq!(rev[0].after, Cell::default());

        // limit で止まる。
        assert_eq!(compare(&before, &after, 1).len(), 1);
        assert!(compare(&before, &after, 0).is_empty());
    }

    #[test]
    fn large_shifted_table_stays_minimal() {
        let build = |skip: Option<u32>, insert: Option<(u32, &str)>| {
            let mut rows = Vec::new();
            for i in 1..=2_000u32 {
                if skip == Some(i) {
                    continue;
                }
                if let Some((at, text)) = insert
                    && at == i
                {
                    rows.push(text.to_owned());
                }
                rows.push(format!("row-{i}"));
            }
            let mut iter = rows.into_iter();
            Book::load_rows("Data", 1, move |row| {
                let Some(text) = iter.next() else { return false };
                row.push(Cell::from(Content::Text(text)));
                true
            })
            .unwrap()
        };

        let before = build(None, None);
        let after = build(Some(500), Some((1_500, "added")));
        let diffs = compare(&before, &after, 100);
        assert_eq!(diffs.len(), 2);
        assert_eq!(diffs[0].at, Pos::new(500, 1));
        assert_eq!(diffs[0].before, Cell::from(Content::Text("row-500".into())));
        assert_eq!(diffs[0].after, Cell::default());
        assert_eq!(diffs[1].at, Pos::new(1_499, 1));
        assert_eq!(diffs[1].before, Cell::default());
        assert_eq!(diffs[1].after, Cell::from(Content::Text("added".into())));
    }
}
