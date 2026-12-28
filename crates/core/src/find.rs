//! 検索と置換。

use std::collections::BTreeMap;

use crate::address::Pos;
use crate::book::{Book, Cell, Used};
use crate::date;
use crate::format;
use crate::layout::Area;
use crate::style::normalize_area;
use crate::value::{Content, Value};

/// 検索の対象。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LookIn {
    /// 表示されている文字（表示形式を当てた後）を探す。
    #[default]
    Display,
    /// 数式のあるセルは数式の文字列を、それ以外は値そのものの文字を探す。
    Formulas,
}

/// 検索と置換の範囲。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// 指定したシートの指定した範囲。
    Area { sheet: usize, area: Area },
    /// 指定したシート全体。
    Sheet(usize),
    /// ブック全体。
    Book,
}

/// 検索と置換の条件。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// 大文字と小文字を区別するか。
    pub case_sensitive: bool,
    /// セル全体と一致するものだけにするか。
    pub whole_cell: bool,
    /// `*`（任意の0文字以上）・`?`（任意の1文字）・`~`（次の1文字をそのまま）をワイルドカードとして扱うか。
    pub wildcard: bool,
    /// 表示文字と数式のどちらを探すか。
    pub look_in: LookIn,
}

/// 見つかったセル。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub sheet: usize,
    pub at: Pos,
    /// 検索した対象文字（表示文字または数式）。
    pub text: String,
}

/// 範囲内のすべての一致を、シート番号・行・列の昇順で返す。
pub fn find_all(book: &Book, scope: Scope, query: &str, options: Options) -> Vec<Match> {
    let Some(pattern) = Pattern::compile(query, options.wildcard, options.case_sensitive) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for (sheet, area) in scope_targets(book, scope) {
        visit_scope_cells(book, sheet, area, |at, cell, value| {
            let text = search_text(book, sheet, at, cell, &value, options.look_in);
            if !text.is_empty() && pattern.matches(&text, options.whole_cell) {
                found.push(Match { sheet, at, text });
            }
        });
    }
    found
}

/// `after` より後ろにある次の一致を返す。末尾まで見たら先頭へ折り返す。
pub fn find_next(
    book: &Book,
    scope: Scope,
    query: &str,
    options: Options,
    after: (usize, Pos),
) -> Option<Match> {
    let mut all = find_all(book, scope, query, options);
    if all.is_empty() {
        return None;
    }
    let idx = all.partition_point(|m| (m.sheet, m.at) <= after);
    Some(all.swap_remove(if idx < all.len() { idx } else { 0 }))
}

/// `before` より前にある前の一致を返す。先頭まで見たら末尾へ折り返す。
pub fn find_prev(
    book: &Book,
    scope: Scope,
    query: &str,
    options: Options,
    before: (usize, Pos),
) -> Option<Match> {
    let mut all = find_all(book, scope, query, options);
    if all.is_empty() {
        return None;
    }
    let idx = all.partition_point(|m| (m.sheet, m.at) < before);
    if idx > 0 { Some(all.swap_remove(idx - 1)) } else { all.pop() }
}

/// 1つのセルを置換した後の `Cell` を返す。一致しないか結果が元と同じなら `None`。
/// `look_in` に関わらずセルの元の内容（日付書式の数値は編集欄の日付文字）を対象にし、
/// 元の表示形式を保つ。
pub fn replace_cell(
    book: &Book,
    sheet: usize,
    at: Pos,
    query: &str,
    replacement: &str,
    options: Options,
) -> Option<Cell> {
    if !at.is_valid() || book.sheet_names().nth(sheet).is_none() {
        return None;
    }
    let pattern = Pattern::compile(query, options.wildcard, options.case_sensitive)?;
    let cell = book.cell(sheet, at);
    apply_replace(book, sheet, at, &cell, &pattern, replacement, options.whole_cell)
}

/// 1シート分の置換結果を、`Book::set_cells` にそのまま渡せる `Vec<(Pos, Cell)>` で返す。
pub fn replace_sheet(
    book: &Book,
    sheet: usize,
    area: Option<Area>,
    query: &str,
    replacement: &str,
    options: Options,
) -> Vec<(Pos, Cell)> {
    let scope = match area {
        Some(area) => Scope::Area { sheet, area },
        None => Scope::Sheet(sheet),
    };
    replace_all(book, scope, query, replacement, options)
        .into_iter()
        .next()
        .map(|(_, cells)| cells)
        .unwrap_or_default()
}

/// 範囲内のすべての置換結果を、シートごとの `(シート番号, Vec<(Pos, Cell)>)` で返す。
pub fn replace_all(
    book: &Book,
    scope: Scope,
    query: &str,
    replacement: &str,
    options: Options,
) -> Vec<(usize, Vec<(Pos, Cell)>)> {
    let Some(pattern) = Pattern::compile(query, options.wildcard, options.case_sensitive) else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for (sheet, area) in scope_targets(book, scope) {
        let mut changes = Vec::new();
        visit_scope_cells(book, sheet, area, |at, cell, _value| {
            if let Some(updated) =
                apply_replace(book, sheet, at, cell, &pattern, replacement, options.whole_cell)
            {
                changes.push((at, updated));
            }
        });
        if !changes.is_empty() {
            results.push((sheet, changes));
        }
    }
    results
}

/// `*` `?` `~` のワイルドカードによる全体一致（フィルターからも使う）。
pub(crate) fn wildcard_matches(text: &str, pattern: &str, case_sensitive: bool) -> bool {
    if pattern.is_empty() {
        return text.is_empty();
    }
    let Some(compiled) = Pattern::compile(pattern, true, case_sensitive) else {
        return text.is_empty();
    };
    compiled.matches(text, true)
}

fn scope_targets(book: &Book, scope: Scope) -> Vec<(usize, Option<Area>)> {
    let count = book.sheet_names().count();
    match scope {
        Scope::Area { sheet, area } => {
            if sheet < count {
                normalize_area(area).into_iter().map(|a| (sheet, Some(a))).collect()
            } else {
                Vec::new()
            }
        }
        Scope::Sheet(sheet) => {
            if sheet < count {
                vec![(sheet, None)]
            } else {
                Vec::new()
            }
        }
        Scope::Book => (0..count).map(|sheet| (sheet, None)).collect(),
    }
}

fn visit_scope_cells(
    book: &Book,
    sheet: usize,
    area: Option<Area>,
    mut visit: impl FnMut(Pos, &Cell, Value),
) {
    // 結果が空の Kept 数式も漏らさずに昇順で渡す。
    let mut kept_extra: BTreeMap<Pos, (Cell, Value)> = book
        .kept(sheet)
        .filter(|(at, _)| area.is_none_or(|a| a.contains(*at)))
        .map(|(at, kept)| (at, (book.cell(sheet, at), kept.value.clone())))
        .collect();

    book.visit_rows(sheet, |row, used| {
        if let Some(a) = area {
            if row < a.first.row {
                return true;
            }
            if row > a.last.row {
                return false;
            }
        }
        // 今の行より上にある未処理の Kept セルを先に渡す。
        let before: Vec<Pos> = kept_extra.range(..Pos::new(row, 1)).map(|(pos, _)| *pos).collect();
        for pos in before {
            if let Some((cell, value)) = kept_extra.remove(&pos) {
                visit(pos, &cell, value);
            }
        }
        for item in used {
            let at = Pos::new(row, item.column);
            if area.is_some_and(|a| !a.contains(at)) {
                continue;
            }
            let before_col: Vec<Pos> =
                kept_extra.range(Pos::new(row, 1)..at).map(|(pos, _)| *pos).collect();
            for pos in before_col {
                if let Some((cell, value)) = kept_extra.remove(&pos) {
                    visit(pos, &cell, value);
                }
            }
            kept_extra.remove(&at);
            visit(at, &item.cell, used_value(item));
        }
        true
    });

    for (pos, (cell, value)) in kept_extra {
        visit(pos, &cell, value);
    }
}

fn used_value(item: &Used) -> Value {
    if let Some(value) = &item.result {
        return value.clone();
    }
    match &item.cell.content {
        Content::Empty => Value::Empty,
        Content::Number(n) => Value::Number(*n),
        Content::Text(s) => Value::Text(s.clone()),
        Content::Bool(b) => Value::Bool(*b),
        Content::Error(e) => Value::Error(*e),
        Content::Formula(_) | Content::Kept(_) => Value::Empty,
    }
}

fn search_text(
    book: &Book,
    sheet: usize,
    at: Pos,
    cell: &Cell,
    value: &Value,
    look_in: LookIn,
) -> String {
    match look_in {
        LookIn::Display => format::display(value, cell.format.as_deref()),
        LookIn::Formulas => match &cell.content {
            Content::Formula(text) => text.clone(),
            Content::Kept(_) => book.formula(sheet, at).unwrap_or_default(),
            _ => format::display(value, None),
        },
    }
}

/// 日付の往復チェックで許す浮動小数点の丸め誤差（1ミリ秒未満）。
const DATE_ROUND_TRIP_EPS: f64 = 1e-9;

fn apply_replace(
    book: &Book,
    sheet: usize,
    at: Pos,
    cell: &Cell,
    pattern: &Pattern,
    replacement: &str,
    whole_cell: bool,
) -> Option<Cell> {
    let is_date = matches!(cell.content, Content::Number(_))
        && cell.format.as_deref().is_some_and(format::is_date);
    let text = replace_target_text(book, sheet, at, cell, is_date)?;
    let next = pattern.replace(&text, replacement, whole_cell)?;
    if next == text {
        return None;
    }
    let updated = if is_date {
        if let Some(serial) = parse_date(&next) {
            Cell { content: Content::Number(serial), format: cell.format.clone() }
        } else {
            let mut parsed = book.read_input(sheet, at, &next);
            if cell.format.is_some() {
                parsed.format = cell.format.clone();
            }
            parsed
        }
    } else {
        let mut parsed = book.read_input(sheet, at, &next);
        if cell.format.is_some() {
            parsed.format = cell.format.clone();
        }
        parsed
    };
    (updated != *cell).then_some(updated)
}

fn replace_target_text(
    book: &Book,
    sheet: usize,
    at: Pos,
    cell: &Cell,
    is_date: bool,
) -> Option<String> {
    // 置換は look_in に関わらずセルの元の内容を対象にし、表示形式による丸めや記号を混ぜない。
    let text = match &cell.content {
        Content::Formula(text) => text.clone(),
        Content::Kept(_) => book.formula(sheet, at)?,
        Content::Number(number) if is_date => date_edit_text(*number)?,
        Content::Number(number) if number.is_finite() => format::plain(*number),
        Content::Text(text) => text.clone(),
        Content::Bool(on) => if *on { "TRUE" } else { "FALSE" }.to_owned(),
        Content::Empty | Content::Error(_) | Content::Number(_) => return None,
    };
    (!text.is_empty()).then_some(text)
}

/// 日付書式の通し番号を、編集欄に出す日付・時刻の文字にする。往復で値が変わるなら `None`。
fn date_edit_text(serial: f64) -> Option<String> {
    if !serial.is_finite() || !(0.0..2_958_466.0).contains(&serial) {
        return None;
    }
    let total = (serial * 86_400.0).round() as i64;
    let day = total.div_euclid(86_400);
    let clock = total.rem_euclid(86_400);
    let hour = clock / 3600;
    let minute = (clock / 60) % 60;
    let second = clock % 60;
    let time_part = if second == 0 {
        format!("{hour:02}:{minute:02}")
    } else {
        format!("{hour:02}:{minute:02}:{second:02}")
    };
    let text = if day == 0 {
        time_part
    } else {
        let (year, month, date) = date::from_serial(day);
        if clock == 0 {
            format!("{year:04}/{month:02}/{date:02}")
        } else {
            format!("{year:04}/{month:02}/{date:02} {time_part}")
        }
    };
    let back = parse_date(&text)?;
    ((back - serial).abs() <= DATE_ROUND_TRIP_EPS).then_some(text)
}

fn parse_date(text: &str) -> Option<f64> {
    date::parse(text, date::this_year()).map(|found| found.serial).or_else(|| date::parse_iso(text))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token {
    Star,
    Any,
    Char(char),
}

struct Pattern {
    tokens: Vec<Token>,
    case_sensitive: bool,
    has_wildcard: bool,
}

impl Pattern {
    fn compile(query: &str, wildcard: bool, case_sensitive: bool) -> Option<Self> {
        if query.is_empty() {
            return None;
        }
        let mut tokens = Vec::with_capacity(query.len());
        let mut has_wildcard = false;
        if wildcard {
            let mut chars = query.chars();
            while let Some(c) = chars.next() {
                match c {
                    '~' => match chars.next() {
                        Some(escaped) => tokens.push(Token::Char(escaped)),
                        None => tokens.push(Token::Char('~')),
                    },
                    '*' => {
                        has_wildcard = true;
                        if tokens.last() != Some(&Token::Star) {
                            tokens.push(Token::Star);
                        }
                    }
                    '?' => {
                        has_wildcard = true;
                        tokens.push(Token::Any);
                    }
                    other => tokens.push(Token::Char(other)),
                }
            }
        } else {
            tokens.extend(query.chars().map(Token::Char));
        }
        Some(Self { tokens, case_sensitive, has_wildcard })
    }

    fn matches(&self, text: &str, whole_cell: bool) -> bool {
        let chars: Vec<char> = text.chars().collect();
        if whole_cell { self.match_whole(&chars) } else { self.find_from(&chars, 0).is_some() }
    }

    fn replace(&self, text: &str, replacement: &str, whole_cell: bool) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        if whole_cell {
            return self.match_whole(&chars).then(|| replacement.to_owned());
        }
        let mut offsets: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        offsets.push(text.len());

        let mut out = String::with_capacity(text.len());
        let mut pos = 0;
        let mut matched = false;
        while pos <= chars.len() {
            let Some((start, end)) = self.find_from(&chars, pos) else {
                break;
            };
            matched = true;
            out.push_str(&text[offsets[pos]..offsets[start]]);
            out.push_str(replacement);
            if end == start {
                // 0文字の一致では必ず1文字進め、無限ループを防ぐ。
                if end >= chars.len() {
                    pos = chars.len();
                    break;
                }
                out.push(chars[end]);
                pos = end + 1;
            } else {
                pos = end;
            }
            if pos == chars.len() {
                break;
            }
        }
        if !matched {
            return None;
        }
        out.push_str(&text[offsets[pos]..]);
        Some(out)
    }

    fn match_whole(&self, chars: &[char]) -> bool {
        if !self.has_wildcard {
            return chars.len() == self.tokens.len()
                && chars.iter().zip(&self.tokens).all(
                    |(&c, &t)| matches!(t, Token::Char(p) if char_eq(c, p, self.case_sensitive)),
                );
        }
        let m = self.tokens.len();
        let mut dp = vec![false; m + 1];
        dp[0] = true;
        propagate_stars(&self.tokens, &mut dp);
        let mut next = vec![false; m + 1];
        for &c in chars {
            next.fill(false);
            step_nfa(&self.tokens, &dp, c, self.case_sensitive, &mut next);
            propagate_stars(&self.tokens, &mut next);
            std::mem::swap(&mut dp, &mut next);
            if !dp.iter().any(|&on| on) {
                return false;
            }
        }
        dp[m]
    }

    fn find_from(&self, chars: &[char], from: usize) -> Option<(usize, usize)> {
        if !self.has_wildcard {
            let len = self.tokens.len();
            if len == 0 || from + len > chars.len() {
                return None;
            }
            for start in from..=chars.len() - len {
                let ok = chars[start..start + len].iter().zip(&self.tokens).all(
                    |(&c, &t)| matches!(t, Token::Char(p) if char_eq(c, p, self.case_sensitive)),
                );
                if ok {
                    return Some((start, start + len));
                }
            }
            return None;
        }
        for start in from..=chars.len() {
            if let Some(end) = self.match_longest(chars, start) {
                return Some((start, end));
            }
        }
        None
    }

    fn match_longest(&self, chars: &[char], start: usize) -> Option<usize> {
        let m = self.tokens.len();
        let mut dp = vec![false; m + 1];
        dp[0] = true;
        propagate_stars(&self.tokens, &mut dp);
        let mut best = dp[m].then_some(start);
        let mut next = vec![false; m + 1];
        for (offset, &c) in chars[start..].iter().enumerate() {
            next.fill(false);
            step_nfa(&self.tokens, &dp, c, self.case_sensitive, &mut next);
            propagate_stars(&self.tokens, &mut next);
            std::mem::swap(&mut dp, &mut next);
            if dp[m] {
                best = Some(start + offset + 1);
            }
            if !dp.iter().any(|&on| on) {
                break;
            }
        }
        best
    }
}

fn propagate_stars(tokens: &[Token], dp: &mut [bool]) {
    for (j, &token) in tokens.iter().enumerate() {
        if dp[j] && token == Token::Star {
            dp[j + 1] = true;
        }
    }
}

fn step_nfa(tokens: &[Token], dp: &[bool], c: char, case_sensitive: bool, next: &mut [bool]) {
    for (j, &token) in tokens.iter().enumerate() {
        if !dp[j] {
            continue;
        }
        match token {
            Token::Star => next[j] = true,
            Token::Any => next[j + 1] = true,
            Token::Char(p) if char_eq(c, p, case_sensitive) => next[j + 1] = true,
            Token::Char(_) => {}
        }
    }
}

fn char_eq(a: char, b: char, case_sensitive: bool) -> bool {
    if case_sensitive || a == b {
        return a == b;
    }
    a.to_lowercase().eq(b.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::MAX_ROWS;
    use crate::input::ColumnKind;

    fn pos(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    fn sample_book() -> Book {
        let mut book = Book::new();
        book.add_sheet().unwrap();
        book.set_cells(
            0,
            "準備",
            vec![
                (pos("A1"), Cell::from(Content::Text("Apple".into()))),
                (pos("B1"), Cell::from(Content::Text("apple pie".into()))),
                (
                    pos("A2"),
                    Cell { content: Content::Number(1200.0), format: Some("#,##0".into()) },
                ),
                (pos("B2"), Cell::from(Content::Formula("=A2*2".into()))),
                (pos("A3"), Cell::from(Content::Text("a*b?c~d".into()))),
            ],
        )
        .unwrap();
        book.set_cells(1, "準備", vec![(pos("C5"), Cell::from(Content::Text("APPLE".into())))])
            .unwrap();
        book
    }

    #[test]
    fn find_all_next_prev_and_scopes() {
        let book = sample_book();
        let all = find_all(&book, Scope::Book, "apple", Options::default());
        assert_eq!(
            all.iter().map(|m| (m.sheet, m.at)).collect::<Vec<_>>(),
            vec![(0, pos("A1")), (0, pos("B1")), (1, pos("C5"))]
        );

        // 大文字小文字の区別とセル全体の一致。
        let exact = find_all(
            &book,
            Scope::Sheet(0),
            "Apple",
            Options { case_sensitive: true, whole_cell: true, ..Default::default() },
        );
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].at, pos("A1"));

        // 次・前の検索と折り返し。
        let next1 = find_next(&book, Scope::Book, "apple", Options::default(), (0, pos("A1")));
        assert_eq!(next1.map(|m| (m.sheet, m.at)), Some((0, pos("B1"))));
        let wrap_next = find_next(&book, Scope::Book, "apple", Options::default(), (1, pos("C5")));
        assert_eq!(wrap_next.map(|m| (m.sheet, m.at)), Some((0, pos("A1"))));

        let prev1 = find_prev(&book, Scope::Book, "apple", Options::default(), (0, pos("B1")));
        assert_eq!(prev1.map(|m| (m.sheet, m.at)), Some((0, pos("A1"))));
        let wrap_prev = find_prev(&book, Scope::Book, "apple", Options::default(), (0, pos("A1")));
        assert_eq!(wrap_prev.map(|m| (m.sheet, m.at)), Some((1, pos("C5"))));

        // 範囲指定（逆向きでも動く）。
        let in_area = find_all(
            &book,
            Scope::Area { sheet: 0, area: Area { first: pos("B1"), last: pos("B1") } },
            "apple",
            Options::default(),
        );
        assert_eq!(in_area.len(), 1);
        assert_eq!(in_area[0].at, pos("B1"));
    }

    #[test]
    fn display_vs_formulas_and_wildcards() {
        let book = sample_book();
        // 表示値「1,200」は Display で見つかり、Formulas では「1200」で見つかる。
        assert_eq!(find_all(&book, Scope::Sheet(0), "1,200", Options::default()).len(), 1);
        assert_eq!(
            find_all(
                &book,
                Scope::Sheet(0),
                "1200",
                Options { look_in: LookIn::Formulas, ..Default::default() }
            )
            .len(),
            1
        );
        // 数式の中「A2*2」は Formulas で見つかり、結果「2400」は Display で見つかる。
        let by_formula = find_all(
            &book,
            Scope::Sheet(0),
            "A2*2",
            Options { look_in: LookIn::Formulas, ..Default::default() },
        );
        assert_eq!(by_formula.len(), 1);
        assert_eq!(by_formula[0].at, pos("B2"));
        let by_display = find_all(&book, Scope::Sheet(0), "2400", Options::default());
        assert_eq!(by_display.len(), 1);
        assert_eq!(by_display[0].at, pos("B2"));

        // ワイルドカード `*` `?` `~`。
        let wc = Options { wildcard: true, whole_cell: true, ..Default::default() };
        assert_eq!(find_all(&book, Scope::Sheet(0), "app*e", wc).len(), 2);
        assert_eq!(find_all(&book, Scope::Sheet(0), "a~*b~?c~~d", wc).len(), 1);
        assert_eq!(find_all(&book, Scope::Sheet(0), "a?b?c?d", wc).len(), 1);
    }

    #[test]
    fn replace_formulas_values_read_input_and_zero_length_guard() {
        let mut book = sample_book();
        book.set_column_kind(0, 3, ColumnKind::Text).unwrap();
        book.type_text(0, pos("C1"), "007").unwrap();

        // 数式セルの置換は数式の文字列を書き換える。
        let changes = replace_sheet(
            &book,
            0,
            None,
            "*2",
            "*3",
            Options { look_in: LookIn::Formulas, ..Default::default() },
        );
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0], (pos("B2"), Cell::from(Content::Formula("=A2*3".into()))));
        book.set_cells(0, "置換", changes).unwrap();
        assert_eq!(book.value(0, pos("B2")), Value::Number(3600.0));

        // 数値は表示形式の記号ではなく元の数値（format::plain）を置換し、元の表示形式を保つ。
        assert_eq!(replace_cell(&book, 0, pos("A2"), "1,200", "2,500", Options::default()), None);
        let num_cell =
            replace_cell(&book, 0, pos("A2"), "1200", "2500", Options::default()).unwrap();
        assert_eq!(
            num_cell,
            Cell { content: Content::Number(2500.0), format: Some("#,##0".into()) }
        );

        // 文字列の列（ColumnKind::Text）では、置換結果が数字でも文字のまま。
        let text_cell = replace_cell(&book, 0, pos("C1"), "7", "8", Options::default()).unwrap();
        assert_eq!(text_cell, Cell::from(Content::Text("008".into())));

        // 0文字に一致し得るワイルドカード `*` でも無限に回らず1回で終える。
        let star_opt = Options { wildcard: true, ..Default::default() };
        let replaced = replace_cell(&book, 0, pos("A1"), "*", "OK", star_opt).unwrap();
        assert_eq!(replaced, Cell::from(Content::Text("OK".into())));
        // 空の検索文字は何も一致しない。
        assert!(find_all(&book, Scope::Book, "", Options::default()).is_empty());
        assert!(replace_all(&book, Scope::Book, "", "x", Options::default()).is_empty());

        // 全列（1,048,576行）の範囲でも空セルを舐めない。
        let big = find_all(
            &book,
            Scope::Area { sheet: 0, area: Area { first: pos("A1"), last: Pos::new(MAX_ROWS, 1) } },
            "*",
            star_opt,
        );
        assert_eq!(big.len(), 3);
    }

    #[test]
    fn replace_preserves_precision_format_and_noop() {
        let mut book = Book::new();
        book.set_column_kind(0, 5, ColumnKind::Text).unwrap();
        book.set_cells(
            0,
            "準備",
            vec![
                (pos("A1"), Cell { content: Content::Number(0.333), format: Some("0%".into()) }),
                (
                    pos("B1"),
                    Cell { content: Content::Number(1234.0), format: Some("#,##0\"円\"".into()) },
                ),
                (
                    pos("C1"),
                    Cell {
                        content: Content::Text("山田".into()), format: Some("@\" 様\"".into())
                    },
                ),
                (pos("D1"), Cell::from(Content::Bool(true))),
                (pos("E1"), Cell::from(Content::Text("abc".into()))),
            ],
        )
        .unwrap();

        // 検索側（Display）は従来どおり表示文字「33%」「1,234円」で探せる。
        assert_eq!(find_all(&book, Scope::Sheet(0), "33%", Options::default()).len(), 1);
        assert_eq!(find_all(&book, Scope::Sheet(0), "1,234円", Options::default()).len(), 1);

        // 0.333（表示「33%」）の「3」→「4」は、元の精度を保った 0.444 と「0%」になる。
        assert_eq!(
            replace_cell(&book, 0, pos("A1"), "3", "4", Options::default()),
            Some(Cell { content: Content::Number(0.444), format: Some("0%".into()) })
        );

        // 「1,234円」の「234」→「567」は、文字にならず数値 1567 と元の書式を保つ。
        assert_eq!(
            replace_cell(&book, 0, pos("B1"), "234", "567", Options::default()),
            Some(Cell { content: Content::Number(1567.0), format: Some("#,##0\"円\"".into()) })
        );

        // 表示形式つきの文字セルでも、表示形式の飾りを本文へ混ぜない。
        assert_eq!(
            replace_cell(&book, 0, pos("C1"), "山田", "佐藤", Options::default()),
            Some(Cell {
                content: Content::Text("佐藤".into()), format: Some("@\" 様\"".into())
            })
        );

        // 真偽値は TRUE・FALSE を対象にする。
        assert_eq!(
            replace_cell(&book, 0, pos("D1"), "TRUE", "FALSE", Options::default()),
            Some(Cell::from(Content::Bool(false)))
        );

        // 列の型が文字なら、置換後が数字になっても文字のまま残す。
        assert_eq!(
            replace_cell(&book, 0, pos("E1"), "abc", "123", Options::default()),
            Some(Cell::from(Content::Text("123".into())))
        );

        // 置換結果が元と同じなら変更に含めない。
        assert_eq!(replace_cell(&book, 0, pos("C1"), "山田", "山田", Options::default()), None);
        assert!(replace_sheet(&book, 0, None, "山田", "山田", Options::default()).is_empty());
        assert_eq!(replace_cell(&book, 0, pos("B1"), "1234", "1234.0", Options::default()), None);
    }

    #[test]
    fn replace_dates_keeps_date_type_time_and_checks_round_trip() {
        let mut book = Book::new();
        let d2026 = date::serial(2026, 12, 28).unwrap() as f64;
        let d2027 = date::serial(2027, 12, 28).unwrap() as f64;
        let clock = (9 * 3600 + 30 * 60 + 15) as f64 / 86_400.0;
        let sub_second = 0.5 / 86_400.0;
        book.set_cells(
            0,
            "準備",
            vec![
                (
                    pos("A1"),
                    Cell {
                        content: Content::Number(d2026),
                        format: Some("ggge\"年\"m\"月\"d\"日\"".into()),
                    },
                ),
                (
                    pos("B1"),
                    Cell {
                        content: Content::Number(d2026 + clock),
                        format: Some("yyyy/m/d".into()),
                    },
                ),
                (
                    pos("C1"),
                    Cell { content: Content::Number(9.5 / 24.0), format: Some("h:mm".into()) },
                ),
                (
                    pos("D1"),
                    Cell {
                        content: Content::Number(d2026 + sub_second),
                        format: Some("yyyy/m/d h:mm:ss".into()),
                    },
                ),
                (
                    pos("E1"),
                    Cell { content: Content::Number(60.0), format: Some("yyyy/m/d".into()) },
                ),
            ],
        )
        .unwrap();

        // 和暦表示の日付も編集欄の「2026/12/28」を対象にし、Auto 列でも日付（数値）と書式を保つ。
        assert_eq!(
            replace_cell(&book, 0, pos("A1"), "2026", "2027", Options::default()),
            Some(Cell {
                content: Content::Number(d2027),
                format: Some("ggge\"年\"m\"月\"d\"日\"".into()),
            })
        );

        // 表示形式が日付だけでも、シリアル値が持つ時刻を失わずに置換する。
        let moved = replace_cell(&book, 0, pos("B1"), "2026", "2027", Options::default()).unwrap();
        assert_eq!(moved.format.as_deref(), Some("yyyy/m/d"));
        match moved.content {
            Content::Number(v) => assert!((v - (d2027 + clock)).abs() < 1e-12, "{v}"),
            other => panic!("日付のままのはず: {other:?}"),
        }

        // 時刻だけのセルも時刻のまま置換できる。
        let shifted = replace_cell(&book, 0, pos("C1"), "09", "10", Options::default()).unwrap();
        assert_eq!(shifted.format.as_deref(), Some("h:mm"));
        match shifted.content {
            Content::Number(v) => assert!((v - 10.5 / 24.0).abs() < 1e-12, "{v}"),
            other => panic!("時刻のままのはず: {other:?}"),
        }

        // 秒未満の端数や 1900/2/29 のように往復で値が変わる日付は置換しない。
        assert_eq!(replace_cell(&book, 0, pos("D1"), "2026", "2027", Options::default()), None);
        assert_eq!(replace_cell(&book, 0, pos("E1"), "1900", "1901", Options::default()), None);

        // 置換後も同じ日付になるなら変更に含めない。
        assert_eq!(replace_cell(&book, 0, pos("A1"), "2026", "2026", Options::default()), None);
    }

    #[test]
    fn unicode_case_fold_never_panics() {
        // バイト長が変わる Unicode 大文字小文字（İ 等）でも安全に動く。
        let mut book = Book::new();
        book.set_cells(0, "準備", vec![(pos("A1"), Cell::from(Content::Text("İabcK".into())))])
            .unwrap();
        let replaced = replace_cell(&book, 0, pos("A1"), "ABC", "XYZ", Options::default()).unwrap();
        assert_eq!(replaced, Cell::from(Content::Text("İXYZK".into())));
    }
}
