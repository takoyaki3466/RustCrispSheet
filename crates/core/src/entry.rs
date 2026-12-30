//! 打っている数式の中のセル参照（R1）。入る所の判定、場所と色の番号、`$` の切り替え、書き換え。
//! 数式が途中でも動くように、構文の解析はしない。

use std::ops::Range;

use crate::address::{Axis, Pos};
use crate::layout::Area;
use crate::refs::{Line, Shape, is_word, quote_sheet, rewrite};
use crate::unfold::{Kind, tokens};

/// 数式の中の参照1つ。
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    /// 文字の中の場所（バイト）。シートの指定を含む。
    pub range: Range<usize>,
    /// `range` のうち、シートの指定の長さ。
    pub prefix: usize,
    /// 書いてあるシートの名前。なければ、数式のあるシート。
    pub sheet: Option<String>,
    pub shape: Shape,
    /// 同じ範囲は同じ番号。0 から、出てきた順に付ける。
    pub color: usize,
}

impl Spot {
    pub fn area(&self) -> Area {
        self.shape.into()
    }
}

/// 数式の中の参照を、前から順に並べる。`home` は数式のあるシートの名前。
/// ほかのブックと、複数のシートにまたがる参照は除く。
pub fn spots(text: &str, home: &str) -> Vec<Spot> {
    if !text.starts_with('=') {
        return Vec::new();
    }
    let mut found: Vec<Spot> = Vec::new();
    let mut known: Vec<(String, Area)> = Vec::new();
    rewrite(text, |reference| {
        let shape = reference.shape?;
        if reference.external || reference.last_sheet.is_some() {
            return None;
        }
        let sheet = reference.sheet.as_deref().map(str::to_owned);
        let key = (sheet.as_deref().unwrap_or(home).to_lowercase(), Area::from(shape));
        let color = known.iter().position(|one| *one == key).unwrap_or_else(|| {
            known.push(key);
            known.len() - 1
        });
        let prefix = reference.prefix.len();
        found.push(Spot { range: reference.range.clone(), prefix, sheet, shape, color });
        None
    });
    found
}

/// 選んでいる範囲（なければカーソル）に、新しい参照が入るか。
/// 直前が `=`・`(`・`,`・`:`・演算子で、すぐ後ろに語が続かない所だけ。
pub fn accepts(text: &str, selection: &Range<usize>) -> bool {
    let (Some(before), Some(after)) = (text.get(..selection.start), text.get(selection.end..))
    else {
        return false;
    };
    if !before.starts_with('=') || after.starts_with(|c| is_word(c) || matches!(c, '\'' | '[')) {
        return false;
    }
    let all = tokens(before);
    let depth = all.iter().fold(0_i32, |depth, token| match token.kind {
        Kind::BraceOpen => depth + 1,
        Kind::BraceClose => depth - 1,
        _ => depth,
    });
    let last = all.iter().rev().find(|token| !matches!(token.kind, Kind::Space | Kind::Newline));
    depth <= 0
        && last.is_some_and(|token| match token.kind {
            Kind::Open | Kind::Comma => true,
            Kind::Other => before[token.range.clone()].ends_with(|c| "=:+-*/^&<>".contains(c)),
            _ => false,
        })
}

/// 参照の書き方。端から端までの行や列は `3:3`・`B:B` にする。
pub fn reference(area: Area, sheet: Option<&str>) -> String {
    let (first, last) = (area.first, area.last);
    let plain = |at| Line { at, fixed: false };
    let shape = if first.row == 1 && last.row == Axis::Rows.limit() {
        Shape::Columns([plain(first.column), plain(last.column)])
    } else if first.column == 1 && last.column == Axis::Columns.limit() {
        Shape::Rows([plain(first.row), plain(last.row)])
    } else if first == last {
        Shape::Cell { row: plain(first.row), column: plain(first.column) }
    } else {
        Shape::Area {
            rows: [plain(first.row), plain(last.row)],
            columns: [plain(first.column), plain(last.column)],
        }
    };
    sheet.map_or_else(|| shape.to_string(), |name| format!("{}!{shape}", quote_sheet(name)))
}

/// `shape` の指す場所を `area` に変える。`$` は保つ。
pub fn moved(shape: Shape, area: Area) -> Shape {
    let pair = |[a, b]: [Line; 2], first: u32, last: u32| {
        let (a, b) = if a.at <= b.at { (a, b) } else { (b, a) };
        [Line { at: first, ..a }, Line { at: last, ..b }]
    };
    let (first, last) = (area.first, area.last);
    match shape {
        Shape::Rows(rows) => Shape::Rows(pair(rows, first.row, last.row)),
        Shape::Columns(columns) => Shape::Columns(pair(columns, first.column, last.column)),
        Shape::Cell { row, column } if first == last => Shape::Cell {
            row: Line { at: first.row, ..row },
            column: Line { at: first.column, ..column },
        },
        Shape::Cell { row, column } => Shape::Area {
            rows: pair([row; 2], first.row, last.row),
            columns: pair([column; 2], first.column, last.column),
        },
        Shape::Area { rows, columns } => Shape::Area {
            rows: pair(rows, first.row, last.row),
            columns: pair(columns, first.column, last.column),
        },
    }
}

/// `F4`：カーソルのある参照（文字を選んでいれば、その中のすべて）の `$` を、次の形へ変える。
/// 返すのは、数式全体と、新しい選択。対象がなければ `None`。
pub fn cycle(text: &str, selection: &Range<usize>) -> Option<(String, Range<usize>)> {
    let touched = |range: &Range<usize>| {
        if selection.is_empty() {
            range.start <= selection.start && selection.start <= range.end
        } else {
            range.start < selection.end && selection.start < range.end
        }
    };
    let mut targets: Vec<Spot> =
        spots(text, "").into_iter().filter(|spot| touched(&spot.range)).collect();
    if selection.is_empty() {
        targets.truncate(1);
    }
    let first = targets.first()?.range.start;
    let next = targets.first().map(|spot| next_marks(spot.shape))?;
    let mut out = text.to_owned();
    let mut end = None;
    for spot in targets.iter().rev() {
        let new = with_marks(spot.shape, next).to_string();
        let old = spot.range.start + spot.prefix..spot.range.end;
        end.get_or_insert(text.len() - old.end);
        out.replace_range(old, &new);
    }
    let end = out.len() - end?;
    Some((out, if selection.is_empty() { end..end } else { first..end }))
}

/// 行と列に `$` を付けるか。
fn next_marks(shape: Shape) -> (bool, bool) {
    match shape {
        Shape::Rows([line, _]) | Shape::Columns([line, _]) => (!line.fixed, !line.fixed),
        Shape::Cell { row, column } | Shape::Area { rows: [row, _], columns: [column, _] } => {
            match (row.fixed, column.fixed) {
                (false, false) => (true, true),
                (true, true) => (true, false),
                (true, false) => (false, true),
                (false, true) => (false, false),
            }
        }
    }
}

fn with_marks(shape: Shape, (row, column): (bool, bool)) -> Shape {
    let set = |fixed| move |line: Line| Some(Line { fixed, ..line });
    shape.map(set(row), set(column)).unwrap_or(shape)
}

/// 枠を動かした後の範囲。表の端で止める。
pub fn shifted(area: Area, rows: i64, columns: i64) -> Area {
    let shift = |first: u32, last: u32, by: i64, limit: u32| {
        // 端から端までの行や列は、その向きには動かない。
        let by = by.clamp(1 - i64::from(first), i64::from(limit) - i64::from(last));
        ((i64::from(first) + by) as u32, (i64::from(last) + by) as u32)
    };
    let (top, bottom) = shift(area.first.row, area.last.row, rows, Axis::Rows.limit());
    let (left, right) = shift(area.first.column, area.last.column, columns, Axis::Columns.limit());
    Area { first: Pos::new(top, left), last: Pos::new(bottom, right) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` の所にカーソルを置く。2つあれば、間を選ぶ。
    fn at(marked: &str) -> (String, Range<usize>) {
        let start = marked.find('|').unwrap();
        let rest = &marked[start + 1..];
        let end = rest.find('|').map_or(start, |end| start + end);
        (marked.replace('|', ""), start..end)
    }

    #[test]
    fn references_go_only_after_openers_and_operators() {
        for yes in [
            "=|",
            "= |",
            "=SUM(|",
            "=SUM(|)",
            "=SUM(A1,|)",
            "=SUM(A1, |)",
            "=A1:|",
            "=A1+|",
            "=A1<>|",
            "=\"a\"&|",
            "=A1+|B1|",
            "=IF(A1>=|,1,2)",
            "=SUM(\n|",
            "='a b'!A1*|",
            "={1,2}+|",
        ] {
            let (text, selection) = at(yes);
            assert!(accepts(&text, &selection), "{yes}");
        }
        for no in [
            "|",
            "|=",
            "A1+|",
            "=A1|",
            "=SUM|",
            "=SUM(A1)|",
            "=\"(|",
            "=\"a,|b\"",
            "='a(|",
            "=|A1",
            "=A1+|SUM(B1)",
            "={1,|",
            "=T[[#All],|",
            "=A1%|",
            "=\"a\"|",
            "=5|",
            "=+|'a b'!A1",
        ] {
            let (text, selection) = at(no);
            assert!(!accepts(&text, &selection), "{no}");
        }
    }

    #[test]
    fn same_ranges_share_a_color() {
        let text = "=SUM(B2:B6)+$B$2:$B$6+売上!C1+Sheet1!B2:B6+\"A1\"+[1]S!A1+S1:S3!A1x+c1";
        let found = spots(text, "sheet1");
        let shown: Vec<_> = found.iter().map(|s| (&text[s.range.clone()], s.color)).collect();
        assert_eq!(
            shown[..4],
            [("B2:B6", 0), ("$B$2:$B$6", 0), ("売上!C1", 1), ("Sheet1!B2:B6", 0)]
        );
        assert_eq!(shown.last(), Some(&("c1", shown.last().unwrap().1)));
        assert!(!shown.iter().any(|(text, _)| text.contains("S!A1")));
        assert!(spots("A1+B1", "s").is_empty());
    }

    #[test]
    fn f4_walks_through_four_forms() {
        let mut now = at("=売上!A|1+B1");
        for wanted in ["=売上!$A$1+B1", "=売上!A$1+B1", "=売上!$A1+B1", "=売上!A1+B1"] {
            now = cycle(&now.0, &now.1).unwrap();
            assert_eq!(now.0, wanted);
            assert_eq!(&now.0[now.1.end..], "+B1");
        }
        let (text, selection) = at("=|A1+B$2:C$3+D:D|+E5");
        let (text, selection) = cycle(&text, &selection).unwrap();
        assert_eq!(text, "=$A$1+$B$2:$C$3+$D:$D+E5");
        assert_eq!(&text[selection], "$A$1+$B$2:$C$3+$D:$D");
        // 数式の終わりまで選んでいても、選択は途中で切れない。
        let (text, selection) = at("=|A1+B1|");
        let (text, selection) = cycle(&text, &selection).unwrap();
        assert_eq!((text.as_str(), &text[selection.clone()]), ("=$A$1+$B$1", "$A$1+$B$1"));
        assert_eq!(cycle(&text, &selection).unwrap().0, "=A$1+B$1");
        let (text, selection) = at("=SUM(3:4|)");
        assert_eq!(cycle(&text, &selection).unwrap().0, "=SUM($3:$4)");
        for none in ["=1+|2", "=\"A|1\"", "A|1"] {
            let (text, selection) = at(none);
            assert_eq!(cycle(&text, &selection), None, "{none}");
        }
    }

    #[test]
    fn references_are_written_like_excel() {
        let area = |text| Area::parse(text).unwrap();
        for text in ["A1", "B2:C6", "B:B", "3:3", "C:E", "2:9"] {
            assert_eq!(reference(area(text), None), text);
        }
        assert_eq!(reference(area("A1"), Some("売上")), "売上!A1");
        assert_eq!(reference(area("B:B"), Some("a b")), "'a b'!B:B");
    }

    #[test]
    fn moving_keeps_the_marks() {
        let change = |text: &str, to: &str| {
            let spot = spots(&format!("={text}"), "").remove(0);
            moved(spot.shape, Area::parse(to).unwrap()).to_string()
        };
        assert_eq!(change("$B$2:B6", "C3:D9"), "$C$3:D9");
        assert_eq!(change("C6:$B$2", "C3:D9"), "$C$3:D9");
        assert_eq!(change("A$1", "B2:C3"), "B$2:C$3");
        assert_eq!(change("$A1", "D4"), "$D4");
        assert_eq!(change("$B:C", "D:F"), "$D:F");
        let by = |text, rows, columns| shifted(Area::parse(text).unwrap(), rows, columns);
        assert_eq!(by("B2:C3", 1, -1), Area::parse("A3:B4").unwrap());
        assert_eq!(by("B2:C3", -9, -9), Area::parse("A1:B2").unwrap());
        assert_eq!(by("B:B", 5, 1), Area::parse("C:C").unwrap());
    }
}
