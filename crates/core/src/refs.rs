//! 数式の文字の中の、セルの参照を書き換える。ほかの部分の書き方は変えない。

use std::borrow::Cow;
use std::ops::Range;

use crate::address::{MAX_COLUMNS, MAX_ROWS, Pos, column_name};

/// 参照の行か列。`fixed` は「$」の有無。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub at: u32,
    pub fixed: bool,
}

/// 参照の形。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Cell { row: Line, column: Line },
    Area { rows: [Line; 2], columns: [Line; 2] },
    Rows([Line; 2]),
    Columns([Line; 2]),
}

/// 見つけた参照。
#[derive(Clone, Debug, PartialEq)]
pub struct Found<'a> {
    /// 文字の中の場所（バイト）。シートの指定を含む。
    pub range: Range<usize>,
    /// 「!」までを含む、書いてあるとおりのシートの指定。
    pub prefix: &'a str,
    /// シートの名前。
    pub sheet: Option<Cow<'a, str>>,
    /// 「Sheet1:Sheet3!」の後ろの名前。
    pub last_sheet: Option<&'a str>,
    /// ほかのブックへの参照。
    pub external: bool,
    /// シートの指定の後ろが、セルの参照でない（シートの中の名前など）ときは `None`。
    pub shape: Option<Shape>,
}

impl Shape {
    /// 行と列を1つずつ書き換える。どれかが `None` なら全体が `None`。
    pub fn map(
        self,
        mut row: impl FnMut(Line) -> Option<Line>,
        mut column: impl FnMut(Line) -> Option<Line>,
    ) -> Option<Self> {
        Some(match self {
            Shape::Cell { row: r, column: c } => Shape::Cell { row: row(r)?, column: column(c)? },
            Shape::Area { rows: [a, b], columns: [c, d] } => {
                Shape::Area { rows: [row(a)?, row(b)?], columns: [column(c)?, column(d)?] }
            }
            Shape::Rows([a, b]) => Shape::Rows([row(a)?, row(b)?]),
            Shape::Columns([a, b]) => Shape::Columns([column(a)?, column(b)?]),
        })
    }
}

impl std::fmt::Display for Shape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mark = |line: &Line| if line.fixed { "$" } else { "" };
        let row = |line: &Line| format!("{}{}", mark(line), line.at);
        let column = |line: &Line| format!("{}{}", mark(line), column_name(line.at));
        match self {
            Shape::Cell { row: r, column: c } => write!(f, "{}{}", column(c), row(r)),
            Shape::Area { rows: [a, b], columns: [c, d] } => {
                write!(f, "{}{}:{}{}", column(c), row(a), column(d), row(b))
            }
            Shape::Rows([a, b]) => write!(f, "{}:{}", row(a), row(b)),
            Shape::Columns([a, b]) => write!(f, "{}:{}", column(a), column(b)),
        }
    }
}

/// 参照ごとに `change` を呼ぶ。`Some` を返したら、その文字に置き換える。
/// `shape` のない参照では、シートの指定だけを置き換える。
pub fn rewrite(text: &str, mut change: impl FnMut(&Found) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut at = 0;
    // 直前が `[1]` のような括弧なら、続くシートの指定はほかのブックのもの。
    let mut bracket = None;
    while at < text.len() {
        let rest = &text[at..];
        let first = rest.as_bytes()[0];
        let start = bracket.take().unwrap_or(at);
        match first {
            b'"' => {
                let end = rest[1..].find('"').map_or(rest.len(), |end| end + 2);
                out.push_str(&rest[..end]);
                at += end;
            }
            b'[' => {
                let end = bracket_end(rest);
                out.push_str(&rest[..end]);
                bracket = Some(at);
                at += end;
            }
            // `#REF!`・`#DIV/0!` など。
            b'#' => {
                let body = rest[1..]
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '/' || c == '_'))
                    .map_or(rest.len(), |end| end + 1);
                let closed = body > 1 && rest[body..].starts_with(['!', '?']);
                let end = body + usize::from(closed);
                out.push_str(&rest[..end]);
                at += end;
            }
            b'\'' => {
                let end = quoted_end(rest);
                if !rest[end..].starts_with('!') {
                    out.push_str(&rest[..end]);
                    at += end;
                    continue;
                }
                let name = &rest[1..end - 1];
                let name = if name.contains("''") {
                    Cow::Owned(name.replace("''", "'"))
                } else {
                    Cow::Borrowed(name)
                };
                let external = name.contains('[');
                let end = at + end + 1;
                let (name, last_sheet) = match &name {
                    Cow::Borrowed(name) => match name.split_once(':') {
                        Some((a, b)) if !external => (Cow::Borrowed(a), Some(b)),
                        _ => (Cow::Borrowed(*name), None),
                    },
                    Cow::Owned(_) => (name, None),
                };
                let found = Found {
                    range: at..at,
                    prefix: &text[at..end],
                    sheet: Some(name),
                    last_sheet,
                    external,
                    shape: None,
                };
                at = finish(text, end, found, &mut out, &mut change);
            }
            _ if is_word(rest.chars().next().unwrap_or(' ')) => {
                let end = word_end(rest);
                let word = &rest[..end];
                let after = &rest[end..];
                if after.starts_with('!') {
                    let external = start != at;
                    let found = Found {
                        range: at..at,
                        prefix: &rest[..=end],
                        sheet: Some(Cow::Borrowed(word)),
                        last_sheet: None,
                        external,
                        shape: None,
                    };
                    at = finish(text, at + end + 1, found, &mut out, &mut change);
                    continue;
                }
                if let Some(second) = after.strip_prefix(':')
                    && part(word).is_none_or(|part| !matches!(part, Part::Cell(..)))
                {
                    let next = word_end(second);
                    if next > 0 && second[next..].starts_with('!') {
                        let found = Found {
                            range: at..at,
                            prefix: &rest[..end + next + 2],
                            sheet: Some(Cow::Borrowed(word)),
                            last_sheet: Some(&second[..next]),
                            external: start != at,
                            shape: None,
                        };
                        at = finish(text, at + end + next + 2, found, &mut out, &mut change);
                        continue;
                    }
                }
                let found = Found {
                    range: at..at,
                    prefix: "",
                    sheet: None,
                    last_sheet: None,
                    external: false,
                    shape: None,
                };
                let next = finish(text, at, found, &mut out, &mut change);
                if next == at {
                    out.push_str(word);
                    at += end;
                } else {
                    at = next;
                }
            }
            _ => {
                let length = rest.chars().next().map_or(1, char::len_utf8);
                out.push_str(&rest[..length]);
                at += length;
            }
        }
    }
    out
}

/// `at` から始まる参照を読み、書き換えた結果を足して、読み終えた場所を返す。
fn finish(
    text: &str,
    at: usize,
    mut found: Found,
    out: &mut String,
    change: &mut impl FnMut(&Found) -> Option<String>,
) -> usize {
    let read = read_shape(&text[at..]);
    let length = read.map_or(0, |(_, length)| length);
    found.shape = read.map(|(shape, _)| shape);
    if found.shape.is_none() && found.prefix.is_empty() {
        return at;
    }
    found.range = at - found.prefix.len()..at + length;
    match change(&found) {
        Some(new) => out.push_str(&new),
        None => {
            out.push_str(found.prefix);
            out.push_str(&text[at..at + length]);
        }
    }
    at + length
}

enum Part {
    Cell(Line, Line),
    Row(Line),
    Column(Line),
}

fn read_shape(text: &str) -> Option<(Shape, usize)> {
    let end = word_end(text);
    let first = part(&text[..end])?;
    let ends = |rest: &str| !rest.starts_with(['(', '!', '[']);
    let second = text[end..].strip_prefix(':').and_then(|rest| {
        let next = word_end(rest);
        ends(&rest[next..]).then(|| part(&rest[..next]).map(|part| (part, end + 1 + next)))?
    });
    match (first, second) {
        (Part::Cell(a, c), Some((Part::Cell(b, d), end))) => {
            Some((Shape::Area { rows: [a, b], columns: [c, d] }, end))
        }
        (Part::Row(a), Some((Part::Row(b), end))) => Some((Shape::Rows([a, b]), end)),
        (Part::Column(a), Some((Part::Column(b), end))) => Some((Shape::Columns([a, b]), end)),
        (Part::Cell(row, column), _) if ends(&text[end..]) => {
            Some((Shape::Cell { row, column }, end))
        }
        _ => None,
    }
}

fn part(word: &str) -> Option<Part> {
    let (word, first) = match word.strip_prefix('$') {
        Some(rest) => (rest, true),
        None => (word, false),
    };
    let letters = word.bytes().take_while(u8::is_ascii_alphabetic).count();
    let (name, rest) = word.split_at(letters);
    if letters > 3 {
        return None;
    }
    let column =
        name.bytes().fold(0u32, |sum, b| sum * 26 + u32::from(b.to_ascii_uppercase() - b'A') + 1);
    if column > MAX_COLUMNS {
        return None;
    }
    if rest.is_empty() {
        return (letters > 0).then_some(Part::Column(Line { at: column, fixed: first }));
    }
    let (rest, second) = match rest.strip_prefix('$') {
        Some(rest) if letters > 0 => (rest, true),
        _ => (rest, false),
    };
    if rest.starts_with('0') || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let row = rest.parse().ok().filter(|row| (1..=MAX_ROWS).contains(row))?;
    Some(if letters == 0 {
        Part::Row(Line { at: row, fixed: first })
    } else {
        Part::Cell(Line { at: row, fixed: second }, Line { at: column, fixed: first })
    })
}

pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '?' | '\\') || !c.is_ascii()
}

pub fn word_end(text: &str) -> usize {
    text.find(|c| !is_word(c)).unwrap_or(text.len())
}

/// `[` から始まる文字の、対になる `]` の後ろ。中の「'」は、次の1文字をそのまま扱う印。
pub fn bracket_end(text: &str) -> usize {
    let mut depth = 0;
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\'' => {
                chars.next();
            }
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
    }
    text.len()
}

fn quoted_end(text: &str) -> usize {
    let mut at = 1;
    while let Some(next) = text[at..].find('\'') {
        at += next + 1;
        if !text[at..].starts_with('\'') {
            return at;
        }
        at += 1;
    }
    text.len()
}

/// シートの指定として書ける形にする。必要なときだけ「'」で囲む。
pub fn quote_sheet(name: &str) -> String {
    let plain = name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.')
        && !name.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && part(name).is_none()
        && !looks_like_r1c1(name);
    if plain { name.to_owned() } else { format!("'{}'", name.replace('\'', "''")) }
}

fn looks_like_r1c1(name: &str) -> bool {
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    let upper = name.to_ascii_uppercase();
    match upper.strip_prefix('R') {
        Some(rest) => rest.split_once('C').map_or(digits(rest), |(r, c)| digits(r) && digits(c)),
        None => upper.strip_prefix('C').is_some_and(digits),
    }
}

/// 数式を別のセルへ写したときの形にする。「$」のない行と列だけが動く。
pub fn translate(text: &str, from: Pos, to: Pos) -> String {
    let moved = |line: Line, from: u32, to: u32, limit: u32| {
        if line.fixed {
            return Some(line);
        }
        // 端を越えた参照は、Excel と同じく反対側へ回り込む。
        let at =
            (i64::from(line.at) - 1 + i64::from(to) - i64::from(from)).rem_euclid(i64::from(limit));
        Some(Line { at: at as u32 + 1, fixed: false })
    };
    if from == to {
        return text.to_owned();
    }
    rewrite(text, |found| {
        let shape = found.shape?.map(
            |row| moved(row, from.row, to.row, MAX_ROWS),
            |column| moved(column, from.column, to.column, MAX_COLUMNS),
        )?;
        Some(format!("{}{shape}", found.prefix))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 見つけた参照を〈〉で囲む。
    fn marked(text: &str) -> String {
        rewrite(text, |found| {
            let shape = found.shape.map(|shape| shape.to_string()).unwrap_or_default();
            let mark = if found.external { "外" } else { "" };
            Some(format!("〈{mark}{}{shape}〉", found.prefix))
        })
    }

    #[test]
    fn finds_only_references() {
        for (text, wanted) in [
            ("=A1+$B$2*C$3", "=〈A1〉+〈$B$2〉*〈C$3〉"),
            ("=SUM(A1:B2,C:D,$3:4)", "=SUM(〈A1:B2〉,〈C:D〉,〈$3:4〉)"),
            ("=LOG10(A1)&\"A1\"\"B2\"", "=LOG10(〈A1〉)&\"A1\"\"B2\""),
            ("=売上!A1+'My ''x'' 1'!B2", "=〈売上!A1〉+〈'My ''x'' 1'!B2〉"),
            ("=[1]Sheet1!A1+'[b.xlsx]S'!A1", "=[1]〈外Sheet1!A1〉+〈外'[b.xlsx]S'!A1〉"),
            ("=Tbl[A1]+Tbl[[#This Row],[B2]]", "=Tbl[A1]+Tbl[[#This Row],[B2]]"),
            ("=#REF!+Sheet1!#REF!+#DIV/0!", "=#REF!+〈Sheet1!〉#REF!+#DIV/0!"),
            ("=SUM(S1:S3!A1)", "=SUM(〈S1〉:〈S3!A1〉)"),
            ("=SUM(One:Three!A1)", "=SUM(〈One:Three!A1〉)"),
            ("=A1:INDEX(B:B,3)", "=〈A1〉:INDEX(〈B:B〉,3)"),
            ("=ABCD1+XFE1+A1048577+A0+1.5+1E5", "=ABCD1+XFE1+A1048577+A0+1.5+1E5"),
            ("=SUM(A1#)+Sheet1!Rate", "=SUM(〈A1〉#)+〈Sheet1!〉Rate"),
        ] {
            assert_eq!(marked(text), wanted, "{text}");
            assert_eq!(rewrite(text, |_| None), text);
        }
    }

    #[test]
    fn translates_like_copying() {
        let moved = |text| translate(text, Pos::new(2, 2), Pos::new(4, 3));
        assert_eq!(moved("=A1+$A1+A$1+$A$1"), "=B3+$A3+B$1+$A$1");
        assert_eq!(moved("=SUM(S!A:B,1:2)&\"A1\""), "=SUM(S!B:C,3:4)&\"A1\"");
        assert_eq!(translate("=A1", Pos::new(2, 2), Pos::new(1, 1)), "=XFD1048576");
    }

    #[test]
    fn quotes_sheets_only_when_needed() {
        for name in ["売上", "Sheet1", "a_b", "Data.2"] {
            assert_eq!(quote_sheet(name), name);
        }
        for name in ["A1", "R1C1", "RC", "2026", "a b", "x-y", "AB"] {
            assert_eq!(quote_sheet(name), format!("'{name}'"));
        }
        assert_eq!(quote_sheet("it's"), "'it''s'");
    }
}
