//! 入れ子の数式を、縦に分けて見せるための行（R2）。分け方だけを決め、文字は変えない。
//! かっこの足りない途中の数式でも動くように、構文の解析はしない。

use std::ops::Range;

use crate::help;
use crate::refs::{bracket_end, is_word, word_end};

/// これより深い関数は分けない。画面に収まらず、処理も重くなるため。
const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `"..."`。閉じていないものは、終わりまで。
    Text,
    /// `'...'`。
    Sheet,
    /// `[...]`。
    Bracket,
    Open,
    Close,
    BraceOpen,
    BraceClose,
    Comma,
    Newline,
    Space,
    Word,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub range: Range<usize>,
}

/// 数式を、すき間なく並んだ部分に分ける。
pub fn tokens(text: &str) -> Vec<Token> {
    let mut all = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let (kind, length) = match c {
            '"' => (Kind::Text, quoted(rest, '"')),
            '\'' => (Kind::Sheet, quoted(rest, '\'')),
            '[' => (Kind::Bracket, bracket_end(rest)),
            '(' => (Kind::Open, 1),
            ')' => (Kind::Close, 1),
            '{' => (Kind::BraceOpen, 1),
            '}' => (Kind::BraceClose, 1),
            ',' => (Kind::Comma, 1),
            '\n' => (Kind::Newline, 1),
            '\r' if rest.starts_with("\r\n") => (Kind::Newline, 2),
            _ if c.is_whitespace() => (Kind::Space, c.len_utf8()),
            _ if is_word(c) => (Kind::Word, word_end(rest)),
            _ => (Kind::Other, c.len_utf8()),
        };
        all.push(Token { kind, range: at..at + length });
        at += length;
    }
    all
}

/// 引用の長さ。2つ続く印は、中の文字。
fn quoted(text: &str, mark: char) -> usize {
    let mut at = 1;
    while let Some(next) = text[at..].find(mark) {
        at += next + 1;
        if !text[at..].starts_with(mark) {
            return at;
        }
        at += 1;
    }
    text.len()
}

/// 1行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// 文字の中の場所（バイト）。元からある改行は含めない。
    pub range: Range<usize>,
    pub depth: usize,
    /// 上の関数の、何という引数か。
    pub role: Option<String>,
    /// この行から始まる部品。
    pub part: Option<usize>,
}

/// 値を求める単位。式の全体と、分けた関数の引数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// 前後の空白と `,` を除いた式。
    pub range: Range<usize>,
    /// どの関数（`calls`）の、何番目の引数か。
    pub of: Option<(usize, usize)>,
    /// `LET` と `LAMBDA` の中。名前の値が決まらない。
    pub bound: bool,
}

/// 行に分けた関数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub name: String,
    /// この関数を含む部品。
    pub within: usize,
    /// 引数の部品。
    pub args: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unfolded {
    pub rows: Vec<Row>,
    /// 外側のものほど前にある。
    pub parts: Vec<Part>,
    pub calls: Vec<Call>,
}

/// 見つけた関数の呼び出し。
struct Found {
    name: Range<usize>,
    open: usize,
    /// 引数の区切りの `,`。
    commas: Vec<usize>,
    close: Option<usize>,
    depth: usize,
    /// 中に、ほかの関数がある。
    nested: bool,
}

/// 数式を行に分ける。`fits` は、文字がその深さの1行に収まるか。
pub fn unfold(text: &str, fits: impl Fn(&str, usize) -> bool) -> Unfolded {
    let start = usize::from(text.starts_with('='));
    let mut maker = Maker { text, found: find_calls(text), fits, out: Unfolded::default() };
    let whole = maker.part(start..text.len(), None, false);
    maker.segment(0..text.len(), 0, None, whole, false);
    let mut out = maker.out;
    // 次の行と同じ所から始まる空の行は、カーソルを置けない。
    let starts: Vec<_> = out.rows.iter().skip(1).map(|row| row.range.start).collect();
    let mut index = 0;
    out.rows.retain(|row| {
        let next = starts.get(index);
        index += 1;
        !(row.range.is_empty() && next == Some(&row.range.start))
    });
    out
}

fn find_calls(text: &str) -> Vec<Found> {
    let all = tokens(text);
    let mut found: Vec<Found> = Vec::new();
    // 開いているかっこ。関数でなければ `None`。
    let mut stack: Vec<Option<usize>> = Vec::new();
    let (mut calls, mut braces) = (0, 0_usize);
    for (index, token) in all.iter().enumerate() {
        let at = token.range.start;
        match token.kind {
            Kind::BraceOpen => braces += 1,
            Kind::BraceClose => braces = braces.saturating_sub(1),
            Kind::Open => {
                let name = index.checked_sub(1).map(|before| &all[before]).filter(|before| {
                    before.kind == Kind::Word
                        && text[before.range.clone()]
                            .starts_with(|c: char| c.is_alphabetic() || c == '_')
                });
                let Some(name) = name else {
                    stack.push(None);
                    continue;
                };
                // すぐ外の関数に印を付ければ、その外にはもう付いている。
                if let Some(outer) = stack.iter().rev().find_map(|open| *open) {
                    found[outer].nested = true;
                }
                stack.push(Some(found.len()));
                found.push(Found {
                    name: name.range.clone(),
                    open: at,
                    commas: Vec::new(),
                    close: None,
                    depth: calls,
                    nested: false,
                });
                calls += 1;
            }
            Kind::Close => {
                if let Some(Some(call)) = stack.pop() {
                    found[call].close = Some(at);
                    calls -= 1;
                }
            }
            Kind::Comma if braces == 0 => {
                if let Some(Some(call)) = stack.last() {
                    found[*call].commas.push(at);
                }
            }
            _ => {}
        }
    }
    found
}

struct Maker<'a, F> {
    text: &'a str,
    /// 開くかっこの順。
    found: Vec<Found>,
    fits: F,
    out: Unfolded,
}

impl<F: Fn(&str, usize) -> bool> Maker<'_, F> {
    fn part(&mut self, range: Range<usize>, of: Option<(usize, usize)>, bound: bool) -> usize {
        let body = &self.text[range.clone()];
        let start = range.start + (body.len() - body.trim_start().len());
        let range = start..(range.start + body.trim_end().len()).max(start);
        self.out.parts.push(Part { range, of, bound });
        self.out.parts.len() - 1
    }

    fn segment(
        &mut self,
        range: Range<usize>,
        depth: usize,
        role: Option<String>,
        part: usize,
        bound: bool,
    ) {
        let mut head = Some((role, part));
        let mut start = range.start;
        let mut index = self.found.partition_point(|call| call.open < range.start);
        while let Some(call) = self.found.get(index).filter(|call| call.open < range.end) {
            let end = call.close.unwrap_or(range.end);
            let whole = &self.text[call.name.start..(end + 1).min(range.end)];
            let split = call.depth < MAX_DEPTH && (call.nested || !(self.fits)(whole, depth));
            // 引数がなければ、分けるものがない。
            let empty = self.text[call.open + 1..end].trim().is_empty() && call.close.is_some();
            if !split || empty {
                index += 1;
                continue;
            }
            let (open, close) = (call.open, call.close);
            let name = plain_name(&self.text[call.name.clone()]).to_ascii_uppercase();
            let bound = bound || matches!(name.as_str(), "LET" | "LAMBDA");
            let mut args = Vec::with_capacity(call.commas.len() + 1);
            let mut from = open + 1;
            for &comma in &call.commas {
                args.push((from..comma, comma + 1));
                from = comma + 1;
            }
            args.push((from..end, end));
            self.push(start..open + 1, depth, head.take());
            let number = self.out.calls.len();
            let roles: Vec<_> = (0..args.len()).map(|index| role_of(&name, index)).collect();
            self.out.calls.push(Call { name, within: part, args: Vec::new() });
            for (place, ((inner, end), role)) in args.into_iter().zip(roles).enumerate() {
                let begin = inner.start;
                let arg = self.part(inner, Some((number, place)), bound);
                self.out.calls[number].args.push(arg);
                self.segment(begin..end, depth + 1, role, arg, bound);
            }
            start = close.unwrap_or(range.end);
            index = self.found.partition_point(|call| call.open < start);
            if close.is_none() {
                return;
            }
        }
        self.push(start..range.end, depth, head);
    }

    /// 元からある改行で分けて、行を足す。
    fn push(&mut self, range: Range<usize>, depth: usize, head: Option<(Option<String>, usize)>) {
        let mut at = range.start;
        let body = &self.text[range];
        // 行の境目にある改行は、空の行にしない。
        let skip = if self.out.rows.is_empty() {
            0
        } else if body.starts_with("\r\n") {
            2
        } else {
            usize::from(body.starts_with('\n'))
        };
        at += skip;
        let (mut role, mut part) = head.map_or((None, None), |(role, part)| (role, Some(part)));
        for line in body[skip..].split('\n') {
            let length = line.strip_suffix('\r').unwrap_or(line).len();
            let (role, part) = (role.take(), part.take());
            self.out.rows.push(Row { range: at..at + length, depth, role, part });
            at += line.len() + 1;
        }
    }
}

/// 新しい関数の頭に付く印を除いた名前。
pub(crate) fn plain_name(name: &str) -> &str {
    name.trim_start_matches("_xlfn.").trim_start_matches("_XLFN.").trim_start_matches("_xlws.")
}

/// 関数の `index` 番目（0 から）の引数の名前。繰り返しは、番号を進める。
fn role_of(name: &str, index: usize) -> Option<String> {
    if name == "IF" {
        return ["条件", "はいのとき", "いいえのとき"].get(index).map(|&role| role.to_owned());
    }
    let help = help::find(name)?;
    let place = help.argument_at(index)?;
    let all: Vec<_> = help.arguments().collect();
    let group = all.iter().filter(|argument| argument.repeats).count();
    let role = all[place].name;
    let digits = role.len() - role.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (stem, number) = role.split_at(role.len() - digits);
    match number.parse::<usize>() {
        Ok(number) if index > place => Some(format!("{stem}{}", number + (index - place) / group)),
        _ => Some(role.to_owned()),
    }
}

/// 関数の名前の場所。
pub fn names(text: &str) -> Vec<Range<usize>> {
    if !text.starts_with('=') {
        return Vec::new();
    }
    find_calls(text).into_iter().map(|call| call.name).collect()
}

/// カーソルのそばのかっこと、対になるかっこの場所。
pub fn pair(text: &str, cursor: usize) -> Option<[usize; 2]> {
    if !text.starts_with('=') {
        return None;
    }
    let mut open = Vec::new();
    let mut found = None;
    for token in tokens(text) {
        match token.kind {
            Kind::Open => open.push(token.range.start),
            Kind::Close => {
                let Some(start) = open.pop() else { continue };
                let pair = [start, token.range.start];
                // カーソルのすぐ前のかっこを、すぐ後ろのものより優先する。
                if pair.iter().any(|at| at + 1 == cursor) {
                    return Some(pair);
                }
                if pair.contains(&cursor) {
                    found = Some(pair);
                }
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(text: &str, width: usize) -> Vec<String> {
        let out = unfold(text, |part, depth| part.chars().count() + depth * 2 <= width);
        out.rows
            .iter()
            .map(|row| {
                let role = row.role.as_ref().map_or(String::new(), |role| format!("{role}："));
                format!("{}{role}{}", "  ".repeat(row.depth), &text[row.range.clone()])
            })
            .collect()
    }

    /// 行をつなぐと、改行を除いて元の文字に戻る。
    fn check(text: &str, width: usize) {
        let out = unfold(text, |part, depth| part.chars().count() + depth * 2 <= width);
        let mut at = 0;
        for row in &out.rows {
            let gap = &text[at..row.range.start];
            assert!(gap.is_empty() || gap == "\n" || gap == "\r\n", "{text:?} {gap:?}");
            assert!(text.is_char_boundary(row.range.end));
            at = row.range.end;
        }
        assert_eq!(at, text.len(), "{text:?}");
        let starts: Vec<_> = out.rows.iter().map(|row| row.range.start).collect();
        assert!(starts.windows(2).all(|two| two[0] < two[1]), "{text:?} {starts:?}");
        for part in &out.parts {
            assert!(text.get(part.range.clone()).is_some());
        }
    }

    #[test]
    fn nested_functions_become_rows() {
        let text = "=IF(SUM(B2:B6)>10000,IF(COUNT(C2:C6)=5,\"達成\",\"入力不足\"),\"未達\")";
        assert_eq!(
            shown(text, 40),
            [
                "=IF(",
                "  条件：SUM(B2:B6)>10000,",
                "  はいのとき：IF(",
                "    条件：COUNT(C2:C6)=5,",
                "    はいのとき：\"達成\",",
                "    いいえのとき：\"入力不足\"",
                "  ),",
                "  いいえのとき：\"未達\"",
                ")",
            ]
        );
        assert_eq!(shown("=SUM(B2:B6)>10000", 40), ["=SUM(B2:B6)>10000"]);
        assert_eq!(shown("=(1+2)*3", 40), ["=(1+2)*3"]);
        // 1行に収まらない関数も分ける。
        assert_eq!(
            shown("=SUM(A1,A2,A3)", 8),
            ["=SUM(", "  数値1：A1,", "  数値2：A2,", "  数値3：A3", ")"]
        );
        let after = shown("=ROUND(SUM(A1:A3),1)/COUNT(A1:A3)", 40);
        assert_eq!(after.last().unwrap(), ")/COUNT(A1:A3)");
    }

    #[test]
    fn unfinished_and_quoted_formulas_are_split() {
        assert_eq!(shown("=IF(SUM(A1", 40), ["=IF(", "  条件：SUM(A1"]);
        assert_eq!(shown("=IF(SUM(A1),", 40), ["=IF(", "  条件：SUM(A1),", "  はいのとき："]);
        assert_eq!(
            shown("=IF(LEN(\"a(b,\"\"c\")>1,{1,2;3,4},'x(,y'!A1)", 40),
            [
                "=IF(",
                "  条件：LEN(\"a(b,\"\"c\")>1,",
                "  はいのとき：{1,2;3,4},",
                "  いいえのとき：'x(,y'!A1",
                ")"
            ]
        );
        let named = shown("=LET(x,SUM(A1:A2),x*2)", 40);
        assert_eq!(named.len(), 5);
        assert_eq!(shown("=SUM(\nA1,\nMAX(B1))", 40)[1], "  数値1：A1,");
        assert_eq!(shown("=A1\n+B1", 40), ["=A1", "+B1"]);
        assert_eq!(shown("", 40), [""]);
        assert_eq!(shown("=IF(NOW(),)", 40).last().unwrap(), ")");
    }

    #[test]
    fn deep_nesting_is_safe() {
        for text in ["=A(".repeat(3000), "=".to_owned() + &"IF(1,".repeat(2000), "(".repeat(5000)] {
            check(&text, 30);
        }
    }

    #[test]
    fn rows_join_back_to_the_formula() {
        let pieces = [
            "IF(",
            "SUM(",
            "LET(",
            "(",
            ")",
            ",",
            "\"a,(\"",
            "\"",
            "'",
            "'s (1'!",
            "{1,2}",
            "{",
            "}",
            "A1",
            "B2:B6",
            "+",
            ">=",
            " ",
            "\n",
            "\r\n",
            "日本語",
            "[",
            "]",
            "T[a]",
            "1.5",
            "x",
            "😀",
        ];
        let mut seed = 20261230_u64;
        let mut next = |limit: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % limit
        };
        for _ in 0..4000 {
            let mut text = "=".to_owned();
            for _ in 0..next(40) {
                text.push_str(pieces[next(pieces.len())]);
            }
            check(&text, next(60));
        }
    }

    #[test]
    fn parentheses_find_their_partner() {
        let text = "=SUM((A1),\")\")";
        assert_eq!(pair(text, 5), Some([4, 13]));
        assert_eq!(pair(text, 6), Some([5, 8]));
        assert_eq!(pair(text, text.len()), Some([4, 13]));
        assert_eq!(pair(text, 7), None);
        assert_eq!(pair("=SUM(A1", 5), None);
        assert_eq!(names(text).first(), Some(&(1..4)));
        assert_eq!(names(text).len(), 1);
    }
}
