//! 入力規則。

use std::collections::HashSet;

use crate::address::{Axis, Pos};
use crate::book::{Book, Cell};
use crate::condition::{
    areas_bounds_and_origin, ensure_equals, eval_formula, is_truthy, normalize_area, shift_area,
    shift_formula,
};
use crate::date;
use crate::format;
use crate::layout::Area;
use crate::refs::{self, Shape};
use crate::value::{Content, Value};

pub use crate::condition::Compare;

/// 案内やエラーに表示する題と文。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub title: String,
    pub body: String,
}

/// 入力規則に合わないときの重さ。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Severity {
    /// 入力を止める。
    #[default]
    Stop,
    /// 注意を出して、続けるか選べる。
    Warning,
    /// 情報だけを出して通す。
    Info,
}

/// 一覧の候補の置き場所。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListSource {
    /// 規則に直接書いた候補。
    Inline(Vec<String>),
    /// セル範囲の参照。`sheet` が `None` なら今のシート。
    Range { sheet: Option<String>, area: Area },
    /// 参照していた範囲が行・列の削除で消えた。
    Invalid,
}

/// 入力規則の種類。
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    List(ListSource),
    Integer {
        op: Compare,
        first: i64,
        second: Option<i64>,
    },
    Decimal {
        op: Compare,
        first: f64,
        second: Option<f64>,
    },
    /// `date.rs` の通し番号で比較する日付。
    Date {
        op: Compare,
        first: f64,
        second: Option<f64>,
    },
    /// 1日を 0〜1 とした時刻。
    Time {
        op: Compare,
        first: f64,
        second: Option<f64>,
    },
    TextLength {
        op: Compare,
        first: usize,
        second: Option<usize>,
    },
    /// 規則の左上のセルを基準に相対参照をずらして評価する数式。
    Formula(String),
}

/// 1つの入力規則。
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub kind: Kind,
    pub allow_blank: bool,
    pub prompt: Option<Message>,
    pub error: Option<Message>,
    pub severity: Severity,
}

impl Rule {
    pub fn new(kind: Kind) -> Self {
        Self { kind, allow_blank: true, prompt: None, error: None, severity: Severity::Stop }
    }
}

/// 入力を断るときの内容。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub severity: Severity,
    pub title: String,
    pub message: String,
}

/// 入力規則の判定結果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Accept,
    Reject(Rejection),
}

/// 入力規則の判定で、セル範囲の参照や数式を読む窓口。
pub trait Source {
    /// 範囲にある使っているセルの値を行・列の順に渡す。`visit` が `false` を返したら止める。
    fn visit_area(&self, sheet: Option<&str>, area: Area, visit: &mut dyn FnMut(&Value) -> bool);

    /// 対象セル向けに相対参照をずらした数式を評価する。
    fn eval_formula(&self, formula: &str, at: Pos) -> Value;
}

/// `Book` の内容を読む [`Source`] の実装。ブックは変更しない。
pub struct BookSource<'a> {
    book: &'a Book,
    sheet: usize,
    pending: Option<(Pos, &'a Value)>,
}

impl<'a> BookSource<'a> {
    /// すでに `book` に入っている値を使って参照と数式を評価する。
    pub fn new(book: &'a Book, sheet: usize) -> Self {
        Self { book, sheet, pending: None }
    }

    /// まだ `book` に書き込んでいない1セルの入力値 `value` を仮に反映して評価する。
    /// 数式の中で `at` 自身を単一セルとして参照している箇所を、その値に置き換えて計算する。
    pub fn with_pending(book: &'a Book, sheet: usize, at: Pos, value: &'a Value) -> Self {
        Self { book, sheet, pending: Some((at, value)) }
    }
}

impl Source for BookSource<'_> {
    fn visit_area(&self, sheet: Option<&str>, area: Area, visit: &mut dyn FnMut(&Value) -> bool) {
        let Some(area) = normalize_area(area) else { return };
        let Some(index) = (match sheet {
            Some(name) => self.book.sheet_index(name),
            None => Some(self.sheet),
        }) else {
            return;
        };
        self.book.visit_rows(index, |row, used| {
            if row < area.first.row {
                return true;
            }
            if row > area.last.row {
                return false;
            }
            for cell in used {
                if cell.column < area.first.column {
                    continue;
                }
                if cell.column > area.last.column {
                    break;
                }
                let value =
                    cell.result.clone().unwrap_or_else(|| content_to_value(&cell.cell.content));
                if !visit(&value) {
                    return false;
                }
            }
            true
        });
    }

    fn eval_formula(&self, formula: &str, at: Pos) -> Value {
        let rewritten = self.pending.map(|(target, value)| {
            let sheet_name = self.book.sheet_names().nth(self.sheet);
            substitute_cell(formula, sheet_name, target, value)
        });
        let expr = rewritten.as_deref().unwrap_or(formula);
        eval_formula(self.book, self.sheet, expr, at)
    }
}

/// 入力後のセルと値が規則に合うかを調べる。
pub fn check(rule: &Rule, cell: &Cell, value: &Value, source: &impl Source) -> Outcome {
    let origin = Pos::new(1, 1);
    check_at(rule, origin, origin, cell, value, source)
}

/// 範囲の左上 `origin` と対象セル `at` を指定して規則に合うかを調べる。
pub fn check_at(
    rule: &Rule,
    origin: Pos,
    at: Pos,
    cell: &Cell,
    value: &Value,
    source: &impl Source,
) -> Outcome {
    if is_blank(cell, value) {
        return if rule.allow_blank {
            Outcome::Accept
        } else {
            reject(rule, "空にできません".to_owned())
        };
    }

    if let Kind::Formula(formula) = &rule.kind {
        let base = ensure_equals(formula);
        let translated = refs::translate(&base, origin, at);
        return if is_truthy(&source.eval_formula(&translated, at)) {
            Outcome::Accept
        } else {
            reject(rule, "入力規則の条件を満たしていません".to_owned())
        };
    }

    if matches!(value, Value::Error(_)) {
        return reject(rule, "計算エラーの値は入れられません".to_owned());
    }

    match &rule.kind {
        Kind::List(list) => check_list(rule, list, cell, value, source),
        Kind::Integer { op, first, second } => check_integer(rule, *op, *first, *second, value),
        Kind::Decimal { op, first, second } => check_decimal(rule, *op, *first, *second, value),
        Kind::Date { op, first, second } => check_date(rule, *op, *first, *second, value),
        Kind::Time { op, first, second } => check_time(rule, *op, *first, *second, value),
        Kind::TextLength { op, first, second } => {
            check_text_length(rule, *op, *first, *second, cell, value)
        }
        Kind::Formula(_) => unreachable!("数式は上で処理済み"),
    }
}

/// 一覧の候補を返す。空を除き、元の順番を保って重複を除き、最大 `limit` 件まで返す。
pub fn candidates(list: &ListSource, source: &impl Source, limit: usize) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |text: String| -> bool {
        if !text.is_empty() && seen.insert(text.clone()) {
            found.push(text);
            return found.len() < limit;
        }
        true
    };
    match list {
        ListSource::Inline(items) => {
            for item in items {
                if !push(item.clone()) {
                    break;
                }
            }
        }
        ListSource::Range { sheet, area } => {
            source.visit_area(sheet.as_deref(), *area, &mut |value| {
                let Some(text) = candidate_text(value) else { return true };
                push(text)
            });
        }
        ListSource::Invalid => {}
    }
    found
}

/// 1つの入力規則と、それが付いている範囲。
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub areas: Vec<Area>,
    pub rule: Rule,
}

impl Entry {
    /// 範囲の左上のセル。数式規則の相対参照の基準になる。
    pub fn origin(&self) -> Option<Pos> {
        areas_bounds_and_origin(&self.areas).map(|(_, origin)| origin)
    }
}

/// 1枚のシートに付いている入力規則の集まり。同じセルには高々1つの規則が付く。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rules {
    entries: Vec<Entry>,
}

impl Rules {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// 範囲に規則を付ける。一部だけ重なる既存の規則は、残りの範囲にそのまま残す。
    pub fn set(&mut self, area: Area, rule: Rule) {
        let Some(area) = normalize_area(area) else { return };
        self.clear(area);
        self.entries.push(Entry { areas: vec![area], rule });
    }

    /// ファイルから読んだ規則を足す。複数の範囲を、1つの規則のままにする。
    pub fn load(&mut self, entry: Entry) {
        for area in &entry.areas {
            self.clear(*area);
        }
        self.entries.push(entry);
    }

    /// 範囲から規則を外す。一部だけ重なるときは、残りの範囲に元の規則を残す。
    pub fn clear(&mut self, area: Area) {
        let Some(cut) = normalize_area(area) else { return };
        self.entries.retain_mut(|entry| {
            let old_origin = entry.origin();
            let mut rest = Vec::new();
            for existing in &entry.areas {
                if let Some(existing) = normalize_area(*existing) {
                    subtract_area(existing, cut, &mut rest);
                }
            }
            entry.areas = rest;
            if entry.areas.is_empty() {
                return false;
            }
            // 残りの範囲の左上が動いたら、数式の相対参照を新しい左上に合わせる。
            if let (Some(from), Some(to), Kind::Formula(text)) =
                (old_origin, entry.origin(), &mut entry.rule.kind)
                && from != to
            {
                *text = refs::translate(&ensure_equals(text), from, to);
            }
            true
        });
    }

    /// 指定したセルに付いている規則を引く。
    pub fn get(&self, at: Pos) -> Option<&Rule> {
        self.entry_at(at).map(|entry| &entry.rule)
    }

    /// 指定したセルを含む [`Entry`] を引く。
    pub fn entry_at(&self, at: Pos) -> Option<&Entry> {
        if !at.is_valid() {
            return None;
        }
        self.entries.iter().find(|entry| entry.areas.iter().any(|area| area.contains(at)))
    }

    /// 指定したセルに対する入力を判定する。規則がなければ通す。
    pub fn check(&self, at: Pos, cell: &Cell, value: &Value, source: &impl Source) -> Outcome {
        let Some(entry) = self.entry_at(at) else { return Outcome::Accept };
        let origin = entry.origin().unwrap_or(at);
        check_at(&entry.rule, origin, at, cell, value, source)
    }

    /// シートの中で、入力規則に合わない使っているセルを探す。
    pub fn invalid_cells(
        &self,
        book: &Book,
        sheet: usize,
        source: &impl Source,
    ) -> Vec<(Pos, Rejection)> {
        if self.entries.is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        book.visit_rows(sheet, |row, used| {
            for item in used {
                let pos = Pos::new(row, item.column);
                let value =
                    item.result.clone().unwrap_or_else(|| content_to_value(&item.cell.content));
                // Excel の無効データのマークと同様、空のセルはここでは拾わない。
                if is_blank(&item.cell, &value) {
                    continue;
                }
                if let Outcome::Reject(reason) = self.check(pos, &item.cell, &value, source) {
                    found.push((pos, reason));
                }
            }
            true
        });
        found
    }

    /// 行・列の挿入に合わせて、対象範囲と規則内の参照を動かす。
    pub fn insert_lines(&mut self, axis: Axis, at: u32, count: u32) {
        self.shift_lines(axis, at, count, true);
    }

    /// 行・列の削除に合わせて、対象範囲と規則内の参照を動かす。範囲が消えた規則は除く。
    pub fn delete_lines(&mut self, axis: Axis, at: u32, count: u32) {
        self.shift_lines(axis, at, count, false);
    }

    fn shift_lines(&mut self, axis: Axis, at: u32, count: u32, insert: bool) {
        if at == 0 || count == 0 || at > axis.limit() {
            return;
        }
        self.entries.retain_mut(|entry| {
            entry.areas = entry
                .areas
                .iter()
                .copied()
                .filter_map(|area| shift_area(area, axis, at, count, insert))
                .collect();
            if entry.areas.is_empty() {
                return false;
            }
            match &mut entry.rule.kind {
                Kind::Formula(text) => {
                    *text = shift_formula(text, axis, at, count, insert);
                }
                Kind::List(source) => {
                    if let ListSource::Range { sheet: None, area } = source {
                        match shift_area(*area, axis, at, count, insert) {
                            Some(moved) => *area = moved,
                            None => *source = ListSource::Invalid,
                        }
                    }
                }
                _ => {}
            }
            true
        });
    }
}

// ---- 判定の内部実装 ----

fn substitute_cell(formula: &str, sheet: Option<&str>, target: Pos, value: &Value) -> String {
    let literal = value_literal(value);
    refs::rewrite(formula, |found| {
        if found.external || found.last_sheet.is_some() {
            return None;
        }
        let same_sheet = match (&found.sheet, sheet) {
            (None, _) => true,
            (Some(name), Some(current)) => name.to_lowercase() == current.to_lowercase(),
            (Some(_), None) => false,
        };
        if !same_sheet {
            return None;
        }
        match found.shape {
            Some(Shape::Cell { row, column })
                if row.at == target.row && column.at == target.column =>
            {
                Some(literal.clone())
            }
            _ => None,
        }
    })
}

fn value_literal(value: &Value) -> String {
    match value {
        Value::Empty => "\"\"".to_owned(),
        Value::Number(number) if number.is_finite() => {
            let text = format::plain(*number);
            if *number < 0.0 { format!("({text})") } else { text }
        }
        Value::Number(_) => "#NUM!".to_owned(),
        Value::Text(text) => format!("\"{}\"", text.replace('"', "\"\"")),
        Value::Bool(on) => (if *on { "TRUE" } else { "FALSE" }).to_owned(),
        Value::Error(kind) => kind.to_string(),
    }
}

fn reject(rule: &Rule, default_body: String) -> Outcome {
    let default_title = match rule.severity {
        Severity::Stop => "入力できません",
        Severity::Warning => "入力の確認",
        Severity::Info => "お知らせ",
    };
    let (title, message) = match &rule.error {
        Some(custom) => (
            if custom.title.is_empty() { default_title.to_owned() } else { custom.title.clone() },
            if custom.body.is_empty() { default_body } else { custom.body.clone() },
        ),
        None => (default_title.to_owned(), default_body),
    };
    Outcome::Reject(Rejection { severity: rule.severity, title, message })
}

fn is_blank(cell: &Cell, value: &Value) -> bool {
    matches!(value, Value::Empty)
        || (matches!(value, Value::Text(text) if text.is_empty())
            && matches!(cell.content, Content::Empty | Content::Text(_) | Content::Formula(_)))
}

fn check_list(
    rule: &Rule,
    list: &ListSource,
    cell: &Cell,
    value: &Value,
    source: &impl Source,
) -> Outcome {
    let candidates = match value {
        Value::Text(text) => (text.clone(), None),
        Value::Number(number) if number.is_finite() => {
            let shown = format::display(value, cell.format.as_deref());
            let plain = format::plain(*number);
            let alt = (shown != plain).then_some(plain);
            (shown, alt)
        }
        Value::Bool(on) => ((if *on { "TRUE" } else { "FALSE" }).to_owned(), None),
        _ => return reject(rule, "一覧から選んでください".to_owned()),
    };
    let matches_item =
        |item: &str| item == candidates.0 || candidates.1.as_deref().is_some_and(|alt| item == alt);
    let found = match list {
        ListSource::Inline(items) => {
            items.iter().any(|item| !item.is_empty() && matches_item(item))
        }
        ListSource::Range { sheet, area } => {
            let mut hit = false;
            source.visit_area(sheet.as_deref(), *area, &mut |item_value| {
                if let Some(item) = candidate_text(item_value)
                    && !item.is_empty()
                    && matches_item(&item)
                {
                    hit = true;
                    return false;
                }
                true
            });
            hit
        }
        ListSource::Invalid => false,
    };
    if found {
        Outcome::Accept
    } else {
        reject(rule, "一覧から選んでください".to_owned())
    }
}

fn check_integer(
    rule: &Rule,
    op: Compare,
    first: i64,
    second: Option<i64>,
    value: &Value,
) -> Outcome {
    let Value::Number(number) = *value else {
        return reject(rule, "整数を入れてください".to_owned());
    };
    if !number.is_finite() || number.fract() != 0.0 {
        return reject(rule, "整数を入れてください".to_owned());
    }
    let matched = if number >= i64::MIN as f64 && number < (i64::MAX as f64) {
        op.matches_ord(number as i64, first, second)
    } else {
        op.matches(number, first as f64, second.map(|s| s as f64))
    };
    if matched {
        Outcome::Accept
    } else {
        reject(
            rule,
            describe_compare(op, &first.to_string(), second.map(|s| s.to_string()), "整数"),
        )
    }
}

fn check_decimal(
    rule: &Rule,
    op: Compare,
    first: f64,
    second: Option<f64>,
    value: &Value,
) -> Outcome {
    let Value::Number(number) = *value else {
        return reject(rule, "数値を入れてください".to_owned());
    };
    if !number.is_finite() {
        return reject(rule, "数値を入れてください".to_owned());
    }
    if op.matches(number, first, second) {
        Outcome::Accept
    } else {
        reject(rule, describe_compare(op, &format_f64(first), second.map(format_f64), "数値"))
    }
}

/// Excel の有効な日付通し番号（1900-01-01 〜 9999-12-31）。
const MAX_DATE_SERIAL: f64 = 2_958_466.0;

fn check_date(rule: &Rule, op: Compare, first: f64, second: Option<f64>, value: &Value) -> Outcome {
    let serial = match value {
        Value::Number(number) if number.is_finite() && (1.0..MAX_DATE_SERIAL).contains(number) => {
            *number
        }
        Value::Text(text) => {
            let parsed = date::parse(text, date::this_year())
                .map(|found| found.serial)
                .or_else(|| date::parse_iso(text))
                .filter(|serial| (1.0..MAX_DATE_SERIAL).contains(serial));
            match parsed {
                Some(serial) => serial,
                None => return reject(rule, "日付を入れてください".to_owned()),
            }
        }
        _ => return reject(rule, "日付を入れてください".to_owned()),
    };
    if op.matches(serial, first, second) {
        Outcome::Accept
    } else {
        reject(rule, describe_compare(op, &format_date(first), second.map(format_date), "日付"))
    }
}

fn check_time(rule: &Rule, op: Compare, first: f64, second: Option<f64>, value: &Value) -> Outcome {
    let serial = match value {
        Value::Number(number) if number.is_finite() && (0.0..1.0).contains(number) => *number,
        Value::Text(text) => {
            let parsed = date::parse(text, date::this_year())
                .filter(|found| found.format == "h:mm")
                .map(|found| found.serial);
            match parsed {
                Some(serial) => serial,
                None => return reject(rule, "時刻を入れてください".to_owned()),
            }
        }
        _ => return reject(rule, "時刻を入れてください".to_owned()),
    };
    if op.matches(serial, first, second) {
        Outcome::Accept
    } else {
        reject(rule, describe_compare(op, &format_time(first), second.map(format_time), "時刻"))
    }
}

fn check_text_length(
    rule: &Rule,
    op: Compare,
    first: usize,
    second: Option<usize>,
    cell: &Cell,
    value: &Value,
) -> Outcome {
    let length = match value {
        Value::Text(text) => text.chars().count(),
        Value::Number(number) if number.is_finite() => {
            format::display(value, cell.format.as_deref()).chars().count()
        }
        Value::Bool(on) => {
            if *on {
                4
            } else {
                5
            }
        }
        _ => return reject(rule, "文字数が条件に合いません".to_owned()),
    };
    if op.matches_ord(length, first, second) {
        Outcome::Accept
    } else {
        let a = format!("{first}文字");
        let b = second.map(|n| format!("{n}文字"));
        reject(rule, describe_compare(op, &a, b, "文字数"))
    }
}

fn describe_compare(op: Compare, first: &str, second: Option<String>, unit: &str) -> String {
    match op {
        Compare::GreaterThan => format!("{first} より大きい{unit}を入れてください"),
        Compare::GreaterOrEqual => format!("{first} 以上の{unit}を入れてください"),
        Compare::LessThan => format!("{first} より小さい{unit}を入れてください"),
        Compare::LessOrEqual => format!("{first} 以下の{unit}を入れてください"),
        Compare::Equal => format!("{first} と等しい{unit}を入れてください"),
        Compare::NotEqual => format!("{first} 以外の{unit}を入れてください"),
        Compare::Between => match second {
            Some(second) => format!("{first} から {second} の間の{unit}を入れてください"),
            None => format!("{unit}の条件に合いません"),
        },
        Compare::NotBetween => match second {
            Some(second) => format!("{first} から {second} の範囲外の{unit}を入れてください"),
            None => format!("{unit}の条件に合いません"),
        },
    }
}

fn format_f64(number: f64) -> String {
    if number.is_finite() { format::plain(number) } else { "無効な値".to_owned() }
}

fn format_date(serial: f64) -> String {
    if !serial.is_finite() || !(0.0..MAX_DATE_SERIAL).contains(&serial) {
        return "無効な日付".to_owned();
    }
    let (year, month, day) = date::from_serial(serial.floor() as i64);
    format!("{year:04}/{month:02}/{day:02}")
}

fn format_time(serial: f64) -> String {
    if !serial.is_finite() || !(0.0..1.0).contains(&serial) {
        return "無効な時刻".to_owned();
    }
    let total = (serial * 86_400.0).round() as u32 % 86_400;
    let hour = total / 3600;
    let minute = (total % 3600) / 60;
    let second = total % 60;
    if second == 0 {
        format!("{hour}:{minute:02}")
    } else {
        format!("{hour}:{minute:02}:{second:02}")
    }
}

fn candidate_text(value: &Value) -> Option<String> {
    match value {
        Value::Empty | Value::Error(_) => None,
        Value::Text(text) => Some(text.clone()),
        Value::Number(number) => number.is_finite().then(|| format::plain(*number)),
        Value::Bool(on) => Some(if *on { "TRUE" } else { "FALSE" }.to_owned()),
    }
}

fn content_to_value(content: &Content) -> Value {
    match content {
        Content::Empty | Content::Formula(_) => Value::Empty,
        Content::Number(n) => Value::Number(*n),
        Content::Text(s) => Value::Text(s.clone()),
        Content::Bool(b) => Value::Bool(*b),
        Content::Error(e) => Value::Error(*e),
        Content::Kept(kept) => kept.value.clone(),
    }
}

/// `target` から `cut` を除いた残りの範囲（最大4つの長方形）を `out` に足す。
pub fn subtract_area(target: Area, cut: Area, out: &mut Vec<Area>) {
    let disjoint = target.last.row < cut.first.row
        || target.first.row > cut.last.row
        || target.last.column < cut.first.column
        || target.first.column > cut.last.column;
    if disjoint {
        out.push(target);
        return;
    }
    let r0 = target.first.row.max(cut.first.row);
    let r1 = target.last.row.min(cut.last.row);
    let c0 = target.first.column.max(cut.first.column);
    let c1 = target.last.column.min(cut.last.column);

    if target.first.row < r0 {
        out.push(Area { first: target.first, last: Pos::new(r0 - 1, target.last.column) });
    }
    if r1 < target.last.row {
        out.push(Area { first: Pos::new(r1 + 1, target.first.column), last: target.last });
    }
    if target.first.column < c0 {
        out.push(Area { first: Pos::new(r0, target.first.column), last: Pos::new(r1, c0 - 1) });
    }
    if c1 < target.last.column {
        out.push(Area { first: Pos::new(r0, c1 + 1), last: Pos::new(r1, target.last.column) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::ErrorKind;

    struct DummySource;

    impl Source for DummySource {
        fn visit_area(&self, _: Option<&str>, _: Area, _: &mut dyn FnMut(&Value) -> bool) {}

        fn eval_formula(&self, _: &str, _: Pos) -> Value {
            Value::Empty
        }
    }

    fn book_with(cells: &[(Pos, Content)]) -> Book {
        let mut book = Book::new();
        let list = cells.iter().map(|(at, content)| (*at, Cell::from(content.clone()))).collect();
        book.set_cells(0, "準備", list).unwrap();
        book
    }

    #[test]
    fn integer_decimal_and_blank_rules() {
        let mut int_rule =
            Rule::new(Kind::Integer { op: Compare::Between, first: 1, second: Some(10) });
        assert_eq!(
            check(&int_rule, &Cell::default(), &Value::Empty, &DummySource),
            Outcome::Accept
        );
        assert_eq!(
            check(&int_rule, &Cell::from(Content::Number(5.0)), &Value::Number(5.0), &DummySource),
            Outcome::Accept
        );
        assert!(matches!(
            check(&int_rule, &Cell::from(Content::Number(5.5)), &Value::Number(5.5), &DummySource),
            Outcome::Reject(_)
        ));
        assert!(matches!(
            check(
                &int_rule,
                &Cell::from(Content::Number(11.0)),
                &Value::Number(11.0),
                &DummySource
            ),
            Outcome::Reject(_)
        ));
        // 空を許さない設定と独自エラー文・重さ。
        int_rule.allow_blank = false;
        int_rule.severity = Severity::Warning;
        int_rule.error = Some(Message { title: "年齢".into(), body: "1〜10で入力".into() });
        let Outcome::Reject(reason) =
            check(&int_rule, &Cell::default(), &Value::Empty, &DummySource)
        else {
            panic!("空は断られるはず");
        };
        assert_eq!(reason.severity, Severity::Warning);
        assert_eq!(reason.title, "年齢");
        assert_eq!(reason.message, "1〜10で入力");

        // 小数・NaN・エラー値。
        let dec =
            Rule::new(Kind::Decimal { op: Compare::GreaterOrEqual, first: -1.5, second: None });
        assert_eq!(
            check(&dec, &Cell::from(Content::Number(-1.5)), &Value::Number(-1.5), &DummySource),
            Outcome::Accept
        );
        assert!(matches!(
            check(
                &dec,
                &Cell::from(Content::Number(f64::NAN)),
                &Value::Number(f64::NAN),
                &DummySource,
            ),
            Outcome::Reject(_)
        ));
        assert!(matches!(
            check(
                &dec,
                &Cell::from(Content::Error(ErrorKind::Div)),
                &Value::Error(ErrorKind::Div),
                &DummySource,
            ),
            Outcome::Reject(_)
        ));
    }

    #[test]
    fn date_time_and_text_length_rules() {
        let start = date::serial(2026, 1, 1).unwrap() as f64;
        let end = date::serial(2026, 12, 31).unwrap() as f64;
        let day = date::serial(2026, 6, 15).unwrap() as f64;
        let date_rule =
            Rule::new(Kind::Date { op: Compare::Between, first: start, second: Some(end) });

        // 通し番号・スラッシュ形式・ISO 形式・和暦のいずれも通る。
        assert_eq!(
            check(&date_rule, &Cell::from(Content::Number(day)), &Value::Number(day), &DummySource),
            Outcome::Accept
        );
        for text in ["2026/06/15", "2026-06-15", "令和8年6月15日"] {
            assert_eq!(
                check(
                    &date_rule,
                    &Cell::from(Content::Text(text.into())),
                    &Value::Text(text.into()),
                    &DummySource,
                ),
                Outcome::Accept,
                "{text}"
            );
        }
        // 範囲外の日付と時刻だけは断る。
        for bad in ["2027/01/01", "9:30", "未定"] {
            assert!(
                matches!(
                    check(
                        &date_rule,
                        &Cell::from(Content::Text(bad.into())),
                        &Value::Text(bad.into()),
                        &DummySource,
                    ),
                    Outcome::Reject(_)
                ),
                "{bad}"
            );
        }

        // 時刻：9:00〜17:30。
        let time_rule = Rule::new(Kind::Time {
            op: Compare::Between,
            first: 9.0 / 24.0,
            second: Some(17.5 / 24.0),
        });
        assert_eq!(
            check(
                &time_rule,
                &Cell::from(Content::Text("12:00".into())),
                &Value::Text("12:00".into()),
                &DummySource,
            ),
            Outcome::Accept
        );
        assert!(matches!(
            check(
                &time_rule,
                &Cell::from(Content::Text("18:00".into())),
                &Value::Text("18:00".into()),
                &DummySource,
            ),
            Outcome::Reject(_)
        ));
        assert!(matches!(
            check(&time_rule, &Cell::from(Content::Number(1.2)), &Value::Number(1.2), &DummySource),
            Outcome::Reject(_)
        ));

        // 文字数（日本語の文字単位）。
        let len_rule =
            Rule::new(Kind::TextLength { op: Compare::LessOrEqual, first: 3, second: None });
        assert_eq!(
            check(
                &len_rule,
                &Cell::from(Content::Text("あいう".into())),
                &Value::Text("あいう".into()),
                &DummySource,
            ),
            Outcome::Accept
        );
        assert!(matches!(
            check(
                &len_rule,
                &Cell::from(Content::Text("あいうえ".into())),
                &Value::Text("あいうえ".into()),
                &DummySource,
            ),
            Outcome::Reject(_)
        ));
    }

    #[test]
    fn list_candidates_and_range_validation() {
        let mut book = book_with(&[
            (Pos::new(1, 3), Content::Text("東京".into())),
            (Pos::new(2, 3), Content::Empty),
            (Pos::new(3, 3), Content::Text("大阪".into())),
            (Pos::new(4, 3), Content::Text("東京".into())),
            (Pos::new(5, 3), Content::Text("福岡".into())),
            (Pos::new(1_000_000, 3), Content::Text("札幌".into())),
        ]);
        // 別シートからの一覧参照も確認する。
        let master = book.add_sheet().unwrap();
        book.rename_sheet(master, "マスタ").unwrap();
        book.set_cells(
            master,
            "マスタ準備",
            vec![
                (Pos::new(1, 1), Cell::from(Content::Text("営業".into()))),
                (Pos::new(2, 1), Cell::from(Content::Text("開発".into()))),
            ],
        )
        .unwrap();

        let source = BookSource::new(&book, 0);
        let list = ListSource::Range { sheet: None, area: Area::parse("C:C").unwrap() };
        assert_eq!(candidates(&list, &source, 3), vec!["東京", "大阪", "福岡"]);
        assert_eq!(candidates(&list, &source, 10), vec!["東京", "大阪", "福岡", "札幌"]);
        assert_eq!(candidates(&list, &source, 0), Vec::<String>::new());

        let rule = Rule::new(Kind::List(list));
        assert_eq!(
            check(
                &rule,
                &Cell::from(Content::Text("札幌".into())),
                &Value::Text("札幌".into()),
                &source
            ),
            Outcome::Accept
        );
        assert!(matches!(
            check(
                &rule,
                &Cell::from(Content::Text("名古屋".into())),
                &Value::Text("名古屋".into()),
                &source
            ),
            Outcome::Reject(_)
        ));

        let other = ListSource::Range {
            sheet: Some("マスタ".into()),
            area: Area::parse("A1:A5").unwrap(),
        };
        assert_eq!(candidates(&other, &source, 10), vec!["営業", "開発"]);

        // 存在しないシートや直接書いた一覧。
        let missing =
            ListSource::Range { sheet: Some("なし".into()), area: Area::parse("A1:A5").unwrap() };
        assert_eq!(candidates(&missing, &source, 10), Vec::<String>::new());

        let inline = ListSource::Inline(vec!["A".into(), String::new(), "B".into(), "A".into()]);
        assert_eq!(candidates(&inline, &source, 10), vec!["A", "B"]);
    }

    #[test]
    fn set_clear_partial_overlap_and_formula_evaluation() {
        let mut rules = Rules::new();
        let r1 = Rule::new(Kind::Formula("=A1>$D$1".into()));
        let r2 = Rule::new(Kind::Integer { op: Compare::GreaterThan, first: 0, second: None });

        rules.set(Area::parse("A1:C3").unwrap(), r1);
        // 1行目を別の規則で上書きすると、元の規則は A2:C3 に残り、左上に合わせて数式が =A2>$D$1 に動く。
        rules.set(Area::parse("A1:C1").unwrap(), r2.clone());
        assert_eq!(rules.get(Pos::new(1, 2)), Some(&r2));
        assert_eq!(rules.get(Pos::new(2, 1)), Some(&Rule::new(Kind::Formula("=A2>$D$1".into()))));

        // 中央の 1 セル（B2）だけ外すと、周囲が残る。
        rules.clear(Area::parse("B2:B2").unwrap());
        assert_eq!(rules.get(Pos::new(2, 2)), None);
        assert!(rules.get(Pos::new(2, 1)).is_some());
        assert!(rules.get(Pos::new(2, 3)).is_some());
        assert!(rules.get(Pos::new(3, 2)).is_some());

        // C3 で BookSource::with_pending を使って評価する（D1=10、A2基準の =A2>$D$1 が =C3>$D$1 にずれる）。
        let book = book_with(&[(Pos::new(1, 4), Content::Number(10.0))]);
        let ok_val = Value::Number(15.0);
        let ok_source = BookSource::with_pending(&book, 0, Pos::new(3, 3), &ok_val);
        assert_eq!(
            rules.check(Pos::new(3, 3), &Cell::from(Content::Number(15.0)), &ok_val, &ok_source),
            Outcome::Accept
        );
        let ng_val = Value::Number(5.0);
        let ng_source = BookSource::with_pending(&book, 0, Pos::new(3, 3), &ng_val);
        assert!(matches!(
            rules.check(Pos::new(3, 3), &Cell::from(Content::Number(5.0)), &ng_val, &ng_source),
            Outcome::Reject(_)
        ));

        // 全列範囲から1セルだけ外しても、残りの範囲が保たれる。
        let mut full = Rules::new();
        full.set(Area::parse("A:A").unwrap(), r2);
        full.clear(Area::cell(Pos::new(500_000, 1)));
        assert!(full.get(Pos::new(499_999, 1)).is_some());
        assert!(full.get(Pos::new(500_000, 1)).is_none());
        assert!(full.get(Pos::new(500_001, 1)).is_some());
    }

    #[test]
    fn invalid_cells_and_line_edits() {
        let book = book_with(&[
            (Pos::new(1, 1), Content::Number(5.0)),
            (Pos::new(2, 1), Content::Number(20.0)),
            (Pos::new(3, 1), Content::Text("文字".into())),
            (Pos::new(4, 1), Content::Empty),
            (Pos::new(5, 1), Content::Formula("=A1*3".into())),
        ]);
        let mut rules = Rules::new();
        rules.set(
            Area::parse("A:A").unwrap(),
            Rule::new(Kind::Integer { op: Compare::Between, first: 1, second: Some(10) }),
        );
        let source = BookSource::new(&book, 0);
        let invalid = rules.invalid_cells(&book, 0, &source);
        let positions: Vec<Pos> = invalid.iter().map(|(pos, _)| *pos).collect();
        // A2(20), A3("文字"), A5(=15) が違反、A1(5) と A4(空) は通る。
        assert_eq!(positions, vec![Pos::new(2, 1), Pos::new(3, 1), Pos::new(5, 1)]);

        // 行・列の挿入と削除で、対象範囲・一覧範囲・数式が追従する。
        let mut edited = Rules::new();
        edited.set(
            Area::parse("A2:A4").unwrap(),
            Rule::new(Kind::List(ListSource::Range {
                sheet: None,
                area: Area::parse("C2:C5").unwrap(),
            })),
        );
        edited.set(Area::parse("B2:B2").unwrap(), Rule::new(Kind::Formula("=A2>0".into())));
        edited.insert_lines(Axis::Rows, 2, 1);
        assert_eq!(edited.entries()[0].areas, vec![Area::parse("A3:A5").unwrap()]);
        assert_eq!(
            edited.entries()[0].rule.kind,
            Kind::List(ListSource::Range { sheet: None, area: Area::parse("C3:C6").unwrap() })
        );
        assert_eq!(edited.entries()[1].areas, vec![Area::parse("B3:B3").unwrap()]);
        assert_eq!(edited.entries()[1].rule.kind, Kind::Formula("=A3>0".into()));

        // 3行目を削除すると、B3 の規則は消え、A3:A5 は A3:A4 に縮む。
        edited.delete_lines(Axis::Rows, 3, 1);
        assert_eq!(edited.entries().len(), 1);
        assert_eq!(edited.entries()[0].areas, vec![Area::parse("A3:A4").unwrap()]);
        assert_eq!(
            edited.entries()[0].rule.kind,
            Kind::List(ListSource::Range { sheet: None, area: Area::parse("C3:C5").unwrap() })
        );

        // 一覧の参照先（C列）をすべて消すと ListSource::Invalid になる。
        edited.delete_lines(Axis::Columns, 3, 1);
        assert_eq!(edited.entries()[0].rule.kind, Kind::List(ListSource::Invalid));
    }
}
