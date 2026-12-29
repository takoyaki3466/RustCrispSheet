//! 周りのセルからの数式の推測（N1）。規則だけで決め、自信がなければ何も出さない。

use std::collections::{BTreeSet, HashMap, HashSet};

use formualizer::parse::parser::{BinaryOperator, ReferenceType, parse};
use formualizer::{ASTNode, ASTNodeType};

use crate::address::{MAX_COLUMNS, MAX_ROWS, Pos, column_name};
use crate::book::Book;
use crate::condition::eval_ast;
use crate::explain::walk;
use crate::format;
use crate::input::ColumnKind;
use crate::refs::{self, Line, Shape};
use crate::style::BorderKind;
use crate::value::Value;

/// 推測した、そのまま入れられる数式。
#[derive(Clone, Debug, PartialEq)]
pub struct Guess {
    /// 「=」で始まる数式。
    pub formula: String,
    /// その場所に入れたときの結果。
    pub value: Value,
}

/// 推測結果の最大件数。
const MAX_GUESSES: usize = 3;
/// 上方向に走査する最大行数。これを超えて続く範囲は出さない。
const MAX_SCAN_ROWS: u32 = 10_000;
/// 左方向に走査する最大列数。これを超えて続く範囲は出さない。
const MAX_SCAN_COLS: u32 = 1_000;
/// 空セル越しに列見出しを探す最大行数。
const MAX_HEADER_LOOKBACK: u32 = 200;
/// 循環参照の追跡でたどる数式セルの上限。
const MAX_CYCLE_NODES: usize = 256;
/// 1つの SUM に並べる小計などの最大項数。
const MAX_SUM_SEGMENTS: usize = 20;

/// よく使う関数。前方一致や検索の並び順で優先する。
const COMMON_FUNCTIONS: &[&str] = &[
    "SUM",
    "IF",
    "AVERAGE",
    "COUNT",
    "COUNTA",
    "COUNTIF",
    "SUMIF",
    "SUMIFS",
    "COUNTIFS",
    "AVERAGEIF",
    "VLOOKUP",
    "XLOOKUP",
    "INDEX",
    "MATCH",
    "IFERROR",
    "IFS",
    "AND",
    "OR",
    "NOT",
    "MAX",
    "MIN",
    "ROUND",
    "ROUNDDOWN",
    "ROUNDUP",
    "INT",
    "ABS",
    "MOD",
    "SUBTOTAL",
    "LEFT",
    "RIGHT",
    "MID",
    "LEN",
    "TRIM",
    "TEXT",
    "CONCAT",
    "TEXTJOIN",
    "SUBSTITUTE",
    "FIND",
    "TODAY",
    "NOW",
    "DATE",
    "YEAR",
    "MONTH",
    "DAY",
    "EOMONTH",
    "DATEDIF",
    "RANK",
    "LARGE",
    "SMALL",
    "MEDIAN",
    "STDEV",
    "UNIQUE",
    "FILTER",
    "SORT",
];

/// `at` に入りそうな数式。確からしい順に、多くて3つ。
pub fn guess(book: &Book, sheet: usize, at: Pos) -> Vec<Guess> {
    if !at.is_valid() || sheet >= book.sheets.len() {
        return Vec::new();
    }
    // 結合セルの左上以外には推測を出さない。
    if book.merges(sheet).find(at).is_some_and(|area| area.first != at) {
        return Vec::new();
    }

    let up_span = if at.row > 1 {
        scan_vertical_numbers(book, sheet, at.column, at.row - 1)
    } else {
        NumSpan::None
    };
    let left_span = if at.column > 1 {
        scan_horizontal_numbers(book, sheet, at.row, at.column - 1)
    } else {
        NumSpan::None
    };

    let row_heading = find_row_heading(book, sheet, at);
    let col_heading = find_col_heading(book, sheet, at, &up_span);
    let col_percent = is_percent_context(book, sheet, at);

    let mut raw: Vec<Candidate> = Vec::new();

    // 1. となり（上・左）の数式を相対参照でずらした形。
    collect_neighbor_candidates(
        book,
        sheet,
        at,
        row_heading.as_ref(),
        col_heading.as_ref(),
        &mut raw,
    );

    // 2. 単価×数量のような行内の積（見出しが「小計」「合計」でも単価・数量が左にあれば優先）。
    let has_price_qty = collect_amount_candidate(
        book,
        sheet,
        at,
        row_heading.as_ref(),
        col_heading.as_ref(),
        &mut raw,
    );

    // 3. 集計（合計・小計・平均・件数・最大・最小）。
    collect_aggregate_candidates(
        book,
        sheet,
        at,
        row_heading.as_ref(),
        col_heading.as_ref(),
        &up_span,
        &left_span,
        has_price_qty,
        &mut raw,
    );

    // 4. 割合・前年比・消費税・税込・税抜・差・残高。
    collect_formula_heading_candidates(
        book,
        sheet,
        at,
        row_heading.as_ref(),
        col_heading.as_ref(),
        col_percent,
        &mut raw,
    );

    finalize_candidates(book, sheet, at, raw)
}

/// 打ちかけの文字に合う関数の名前。名前の一致と周りの状況で並べる。日本語でも探せる。
pub fn functions(
    book: &Book,
    sheet: usize,
    at: Pos,
    typed: &str,
    limit: usize,
) -> Vec<&'static str> {
    let query = normalize_query(typed);
    if query.is_empty() || limit == 0 {
        return Vec::new();
    }
    let guessed = guessed_function_names(book, sheet, at);
    let entries: Vec<HelpEntry<'static>> = crate::help::all()
        .map(|help| HelpEntry {
            name: help.name,
            summary: help.summary,
            words: help.words,
            purpose: help.purpose.name(),
        })
        .collect();
    search_functions(&query, &guessed, &entries, limit)
}

// ---- 見出しの分類 ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaxRate {
    Ten,
    Eight,
}

impl TaxRate {
    fn tax_factor(self) -> &'static str {
        match self {
            TaxRate::Ten => "0.1",
            TaxRate::Eight => "0.08",
        }
    }

    fn gross_factor(self) -> &'static str {
        match self {
            TaxRate::Ten => "1.1",
            TaxRate::Eight => "1.08",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AggKind {
    Sum,
    Subtotal,
    Average,
    Count,
    Max,
    Min,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeadingKind {
    Aggregate(AggKind),
    Ratio,
    PeriodRatio { growth: bool },
    TargetRatio,
    Tax(TaxRate),
    TaxIncluded(TaxRate),
    TaxIncludedTotal(TaxRate),
    TaxExcluded(TaxRate),
    Diff { first_minus_second: bool, ambiguous: bool },
    Balance,
    Amount,
}

impl HeadingKind {
    fn is_aggregate(self) -> bool {
        matches!(self, HeadingKind::Aggregate(_) | HeadingKind::TaxIncludedTotal(_))
    }
}

#[derive(Clone, Debug)]
struct Heading {
    pos: Pos,
    norm: String,
    kind: Option<HeadingKind>,
}

/// 空白・全角英数記号・大小文字の違いを吸収して見出しを正規化する。
fn normalize_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if c.is_whitespace() || c == '\u{3000}' {
            continue;
        }
        let mapped = match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '￥' => '¥',
            '−' => '-',
            _ => c,
        };
        out.push(mapped.to_ascii_lowercase());
    }
    out
}

fn contains_percent_number(norm: &str, digits: &str) -> bool {
    let needle = format!("{digits}%");
    let mut offset = 0;
    while let Some(found) = norm[offset..].find(&needle) {
        let start = offset + found;
        let preceded_by_digit =
            norm[..start].chars().next_back().is_some_and(|c| c.is_ascii_digit());
        if !preceded_by_digit {
            return true;
        }
        offset = start + needle.len();
    }
    false
}

fn detect_tax_rate(norm: &str) -> TaxRate {
    if norm.contains("軽減") || contains_percent_number(norm, "8") {
        TaxRate::Eight
    } else {
        TaxRate::Ten
    }
}

fn classify_heading(norm: &str) -> Option<HeadingKind> {
    if norm.is_empty() || norm.chars().count() > 24 {
        return None;
    }
    // 税金系。
    if norm.contains("税込")
        && (norm.contains("合計") || norm.contains("総計") || norm.contains("総額"))
    {
        return Some(HeadingKind::TaxIncludedTotal(detect_tax_rate(norm)));
    }
    if norm.contains("消費税")
        || norm == "税額"
        || norm == "外税"
        || norm == "内税"
        || norm == "tax"
        || (norm.starts_with("税") && norm.contains('%'))
    {
        return Some(HeadingKind::Tax(detect_tax_rate(norm)));
    }
    if norm.contains("税込") || norm.contains("税込み") {
        return Some(HeadingKind::TaxIncluded(detect_tax_rate(norm)));
    }
    if norm.contains("税抜") || norm.contains("税抜き") || norm.contains("本体価格") {
        return Some(HeadingKind::TaxExcluded(detect_tax_rate(norm)));
    }

    // 比率・前年比系。
    if norm.contains("増減率")
        || norm.contains("伸び率")
        || norm.contains("成長率")
        || norm.contains("変化率")
        || matches!(norm, "yoy" | "mom" | "qoq" | "growth")
    {
        return Some(HeadingKind::PeriodRatio { growth: true });
    }
    if norm.contains("前年比")
        || norm.contains("前月比")
        || norm.contains("前期比")
        || norm.contains("前週比")
        || norm.contains("前日比")
        || norm.contains("昨年比")
        || norm.contains("先月比")
    {
        return Some(HeadingKind::PeriodRatio { growth: false });
    }
    if norm.contains("達成率")
        || norm.contains("進捗率")
        || norm.contains("消化率")
        || norm.contains("予算比")
        || norm.contains("目標比")
    {
        return Some(HeadingKind::TargetRatio);
    }
    if norm.contains("構成比")
        || norm.contains("割合")
        || norm.contains("比率")
        || norm.contains("シェア")
        || norm.contains("占有率")
        || matches!(norm, "ratio" | "share" | "percent" | "percentage" | "%")
    {
        return Some(HeadingKind::Ratio);
    }

    // 集計系。
    if norm.contains("平均") || matches!(norm, "average" | "avg" | "mean") {
        return Some(HeadingKind::Aggregate(AggKind::Average));
    }
    if norm.contains("最大") || norm.contains("最高") || matches!(norm, "max" | "maximum") {
        return Some(HeadingKind::Aggregate(AggKind::Max));
    }
    if norm.contains("最小") || norm.contains("最低") || matches!(norm, "min" | "minimum") {
        return Some(HeadingKind::Aggregate(AggKind::Min));
    }
    if norm.contains("件数")
        || norm.contains("個数")
        || norm.contains("人数")
        || norm.contains("社数")
        || norm.contains("回数")
        || norm.contains("データ数")
        || norm.contains("項目数")
        || norm.contains("総数")
        || norm == "count"
    {
        return Some(HeadingKind::Aggregate(AggKind::Count));
    }

    // 差・利益・残高。
    if norm.contains("利益") || norm.contains("粗利") || norm.contains("損益") || norm == "profit"
    {
        return Some(HeadingKind::Diff { first_minus_second: true, ambiguous: false });
    }
    if norm.contains("増減") || norm.contains("前年差") || norm.contains("前月差") {
        return Some(HeadingKind::Diff { first_minus_second: false, ambiguous: false });
    }
    if norm.contains("差額")
        || norm.contains("差分")
        || norm.contains("差異")
        || matches!(norm, "差" | "diff" | "difference" | "variance")
    {
        return Some(HeadingKind::Diff { first_minus_second: false, ambiguous: true });
    }
    if norm.contains("残高")
        || norm.contains("残額")
        || norm.contains("累計")
        || norm.contains("累積")
        || matches!(norm, "残" | "balance" | "cumulative")
    {
        return Some(HeadingKind::Balance);
    }

    // 小計・合計。
    if norm.contains("小計") || norm == "subtotal" {
        return Some(HeadingKind::Aggregate(AggKind::Subtotal));
    }
    if is_sum_label(norm) {
        return Some(HeadingKind::Aggregate(AggKind::Sum));
    }

    // 金額（単価×数量の列）。
    if norm.contains("金額")
        || norm.contains("代金")
        || matches!(norm, "売上" | "売上高" | "価格" | "amount")
    {
        return Some(HeadingKind::Amount);
    }

    None
}

fn is_sum_label(norm: &str) -> bool {
    norm.contains("合計")
        || norm.contains("総計")
        || norm.contains("計額")
        || matches!(norm, "計" | "集計" | "total" | "sum" | "grandtotal")
        || norm.ends_with("月計")
        || norm.ends_with("年計")
        || norm.ends_with("日計")
        || norm.ends_with("週計")
}

fn is_price_label(norm: &str) -> bool {
    norm.contains("単価")
        || norm.contains("値段")
        || norm.contains("料金")
        || matches!(norm, "価格" | "販売価格" | "定価" | "price" | "unitprice" | "rate")
}

fn is_quantity_label(norm: &str) -> bool {
    norm.contains("数量")
        || norm.contains("個数")
        || norm.contains("点数")
        || norm.contains("本数")
        || norm.contains("枚数")
        || norm.contains("台数")
        || norm.contains("人数")
        || norm.contains("日数")
        || norm.contains("時間")
        || norm.contains("件数")
        || matches!(norm, "qty" | "quantity" | "units" | "count")
}

fn is_key_or_header_label(norm: &str) -> bool {
    matches!(
        norm,
        "項目"
            | "品名"
            | "商品"
            | "商品名"
            | "部門"
            | "部署"
            | "支店"
            | "店舗"
            | "区分"
            | "分類"
            | "科目"
            | "内容"
            | "名称"
            | "名前"
            | "氏名"
            | "担当"
            | "担当者"
            | "月"
            | "年"
            | "年度"
            | "日付"
            | "顧客"
            | "取引先"
            | "製品"
            | "品番"
            | "番号"
            | "コード"
            | "no"
            | "no."
            | "id"
            | "name"
            | "item"
            | "category"
    )
}

fn is_index_column_label(norm: &str) -> bool {
    matches!(
        norm,
        "年" | "年度"
            | "月"
            | "日"
            | "日付"
            | "番号"
            | "品番"
            | "コード"
            | "no"
            | "no."
            | "id"
            | "year"
            | "month"
    )
}

fn is_old_period_label(norm: &str) -> bool {
    norm.contains("前年")
        || norm.contains("昨年")
        || norm.contains("前月")
        || norm.contains("先月")
        || norm.contains("前期")
        || norm.contains("前週")
        || norm.contains("前日")
        || norm.contains("予算")
        || norm.contains("目標")
        || norm.contains("計画")
        || norm.contains("予定")
}

fn is_new_period_label(norm: &str) -> bool {
    norm.contains("今年")
        || norm.contains("当年")
        || norm.contains("今月")
        || norm.contains("当月")
        || norm.contains("今期")
        || norm.contains("当期")
        || norm.contains("今週")
        || norm.contains("当日")
        || norm.contains("実績")
}

fn is_income_label(norm: &str) -> bool {
    norm.contains("売上")
        || norm.contains("収入")
        || norm.contains("入金")
        || norm.contains("収益")
        || norm.contains("定価")
        || norm.contains("借方")
}

fn is_expense_label(norm: &str) -> bool {
    norm.contains("原価")
        || norm.contains("費用")
        || norm.contains("経費")
        || norm.contains("支出")
        || norm.contains("出金")
        || norm.contains("仕入")
        || norm.contains("値引")
        || norm.contains("貸方")
}

// ---- セルの読み取りと範囲走査 ----

fn cell_format(book: &Book, sheet: usize, pos: Pos) -> Option<&str> {
    book.sheets.get(sheet)?.formats.get(&pos).map(std::ops::Deref::deref)
}

fn is_date_cell(book: &Book, sheet: usize, pos: Pos) -> bool {
    book.column_kind(sheet, pos.column) == ColumnKind::Date
        || cell_format(book, sheet, pos).is_some_and(format::is_date)
}

fn is_percent_format(fmt: &str) -> bool {
    !format::is_date(fmt) && !format::is_general(fmt) && fmt.contains('%')
}

fn is_percent_context(book: &Book, sheet: usize, at: Pos) -> bool {
    if cell_format(book, sheet, at).is_some_and(is_percent_format) {
        return true;
    }
    at.row > 1
        && cell_format(book, sheet, Pos::new(at.row - 1, at.column)).is_some_and(is_percent_format)
}

fn effective_pos(book: &Book, sheet: usize, pos: Pos) -> Pos {
    book.merges(sheet).find(pos).map_or(pos, |area| area.first)
}

fn effective_text(book: &Book, sheet: usize, pos: Pos) -> Option<String> {
    let anchor = effective_pos(book, sheet, pos);
    match book.value(sheet, anchor) {
        Value::Text(text) if !text.trim().is_empty() => Some(text),
        _ => None,
    }
}

fn heading_at(book: &Book, sheet: usize, pos: Pos) -> Option<Heading> {
    let text = effective_text(book, sheet, pos)?;
    let norm = normalize_label(&text);
    if norm.is_empty() {
        return None;
    }
    let kind = classify_heading(&norm);
    Some(Heading { pos: effective_pos(book, sheet, pos), norm, kind })
}

fn numeric_value(book: &Book, sheet: usize, pos: Pos) -> Option<f64> {
    match book.value(sheet, pos) {
        Value::Number(n) if n.is_finite() => Some(n),
        _ => None,
    }
}

fn non_date_number(book: &Book, sheet: usize, pos: Pos) -> Option<f64> {
    if is_date_cell(book, sheet, pos) {
        return None;
    }
    numeric_value(book, sheet, pos)
}

fn is_non_empty(book: &Book, sheet: usize, pos: Pos) -> bool {
    !matches!(book.value(sheet, effective_pos(book, sheet, pos)), Value::Empty)
}

#[derive(Clone, Copy, Debug)]
enum CellNum {
    Number,
    MergedContinue,
    Stop,
}

#[derive(Clone, Copy, Debug)]
enum NumSpan {
    None,
    Truncated,
    Found { start: u32, end: u32 },
}

fn vertical_cell_num(book: &Book, sheet: usize, pos: Pos) -> CellNum {
    match book.value(sheet, pos) {
        Value::Number(n) if n.is_finite() => CellNum::Number,
        Value::Empty => {
            if let Some(area) = book.merges(sheet).find(pos)
                && area.first.column == pos.column
                && area.first.row < pos.row
                && numeric_value(book, sheet, area.first).is_some()
            {
                CellNum::MergedContinue
            } else {
                CellNum::Stop
            }
        }
        _ => CellNum::Stop,
    }
}

fn horizontal_cell_num(book: &Book, sheet: usize, pos: Pos) -> CellNum {
    match book.value(sheet, pos) {
        Value::Number(n) if n.is_finite() => CellNum::Number,
        Value::Empty => {
            if let Some(area) = book.merges(sheet).find(pos)
                && area.first.row == pos.row
                && area.first.column < pos.column
                && numeric_value(book, sheet, area.first).is_some()
            {
                CellNum::MergedContinue
            } else {
                CellNum::Stop
            }
        }
        _ => CellNum::Stop,
    }
}

fn is_heavy_border(kind: BorderKind) -> bool {
    matches!(kind, BorderKind::Medium | BorderKind::Thick | BorderKind::Double)
}

fn has_vertical_table_break(
    book: &Book,
    sheet: usize,
    col: u32,
    upper_row: u32,
    lower_row: u32,
    end_row: u32,
) -> bool {
    let style = book.style(sheet);
    let upper = style.get(Pos::new(upper_row, col));
    let lower = style.get(Pos::new(lower_row, col));

    if is_heavy_border(upper.borders.bottom.kind) || is_heavy_border(lower.borders.top.kind) {
        return true;
    }
    // 枠で囲まれた表の上端（上側のセルは無装飾）。
    let lower_bordered = lower.borders.top.kind != BorderKind::None
        && (lower.borders.left.kind != BorderKind::None
            || lower.borders.right.kind != BorderKind::None
            || lower.borders.bottom.kind != BorderKind::None);
    let upper_plain = upper.borders.top.kind == BorderKind::None
        && upper.borders.left.kind == BorderKind::None
        && upper.borders.right.kind == BorderKind::None
        && upper.fill.is_none();
    if lower_bordered && upper_plain {
        return true;
    }
    // 見出し行の下線だけがある形。
    if upper.borders.bottom.kind != BorderKind::None
        && lower.borders.bottom.kind == BorderKind::None
        && upper.borders.top.kind == BorderKind::None
        && lower.borders.top.kind == BorderKind::None
    {
        return true;
    }
    // 見出し行だけ塗りがある形（しま模様は途切れさせない）。
    if upper.fill.is_some() && lower.fill.is_none() {
        let next_also_unfilled =
            lower_row == end_row || style.get(Pos::new(lower_row + 1, col)).fill.is_none();
        let prev_different =
            upper_row == 1 || style.get(Pos::new(upper_row - 1, col)).fill != upper.fill;
        if next_also_unfilled && prev_different {
            return true;
        }
    }
    false
}

fn has_horizontal_table_break(
    book: &Book,
    sheet: usize,
    row: u32,
    left_col: u32,
    right_col: u32,
    end_col: u32,
) -> bool {
    let style = book.style(sheet);
    let left = style.get(Pos::new(row, left_col));
    let right = style.get(Pos::new(row, right_col));

    if is_heavy_border(left.borders.right.kind) || is_heavy_border(right.borders.left.kind) {
        return true;
    }
    let right_bordered = right.borders.left.kind != BorderKind::None
        && (right.borders.top.kind != BorderKind::None
            || right.borders.bottom.kind != BorderKind::None
            || right.borders.right.kind != BorderKind::None);
    let left_plain = left.borders.left.kind == BorderKind::None
        && left.borders.top.kind == BorderKind::None
        && left.borders.bottom.kind == BorderKind::None
        && left.fill.is_none();
    if right_bordered && left_plain {
        return true;
    }
    if left.fill.is_some() && right.fill.is_none() {
        let next_also_unfilled =
            right_col == end_col || style.get(Pos::new(row, right_col + 1)).fill.is_none();
        let prev_different =
            left_col == 1 || style.get(Pos::new(row, left_col - 1)).fill != left.fill;
        if next_also_unfilled && prev_different {
            return true;
        }
    }
    false
}

fn scan_vertical_numbers(book: &Book, sheet: usize, col: u32, start_row: u32) -> NumSpan {
    let mut row = start_row;
    let mut steps = 0u32;
    let mut count = 0u32;
    let mut top = start_row;
    let has_style = !book.style(sheet).is_empty();

    while row >= 1 {
        let pos = Pos::new(row, col);
        match vertical_cell_num(book, sheet, pos) {
            CellNum::Number => {
                count += 1;
                top = row;
            }
            CellNum::MergedContinue => {
                top = row;
            }
            CellNum::Stop => break,
        }
        steps += 1;
        if row == 1 {
            break;
        }
        if steps >= MAX_SCAN_ROWS {
            if !matches!(vertical_cell_num(book, sheet, Pos::new(row - 1, col)), CellNum::Stop) {
                return NumSpan::Truncated;
            }
            break;
        }
        if has_style && has_vertical_table_break(book, sheet, col, row - 1, row, start_row) {
            break;
        }
        row -= 1;
    }

    if count == 0 {
        return NumSpan::None;
    }
    // 先頭セルが見出し（年 2024 や見出し書式など）なら範囲から外す。
    let start = trim_vertical_header(book, sheet, col, top, start_row);
    NumSpan::Found { start, end: start_row }
}

fn scan_horizontal_numbers(book: &Book, sheet: usize, row: u32, start_col: u32) -> NumSpan {
    let mut col = start_col;
    let mut steps = 0u32;
    let mut count = 0u32;
    let mut left = start_col;
    let has_style = !book.style(sheet).is_empty();

    while col >= 1 {
        let pos = Pos::new(row, col);
        // 横方向の数値走査では日付列を含めない。
        if is_date_cell(book, sheet, pos) {
            break;
        }
        match horizontal_cell_num(book, sheet, pos) {
            CellNum::Number => {
                count += 1;
                left = col;
            }
            CellNum::MergedContinue => {
                left = col;
            }
            CellNum::Stop => break,
        }
        steps += 1;
        if col == 1 {
            break;
        }
        if steps >= MAX_SCAN_COLS {
            let prev = Pos::new(row, col - 1);
            if !is_date_cell(book, sheet, prev)
                && !matches!(horizontal_cell_num(book, sheet, prev), CellNum::Stop)
            {
                return NumSpan::Truncated;
            }
            break;
        }
        if has_style && has_horizontal_table_break(book, sheet, row, col - 1, col, start_col) {
            break;
        }
        col -= 1;
    }

    if count == 0 {
        return NumSpan::None;
    }
    let start = trim_horizontal_header(book, sheet, row, left, start_col);
    NumSpan::Found { start, end: start_col }
}

fn as_integer_year(value: f64) -> Option<u32> {
    if !value.is_finite() || value.fract() != 0.0 || !(1900.0..=2100.0).contains(&value) {
        return None;
    }
    Some(value as u32)
}

fn has_numeric_format(fmt: &str) -> bool {
    !format::is_general(fmt)
        && !format::is_date(fmt)
        && (fmt.contains(',')
            || fmt.contains('%')
            || fmt.contains('¥')
            || fmt.contains('円')
            || fmt.contains('$'))
}

/// 縦範囲の先頭行が見出し（年 2024・日付見出し・太字/塗りの見出し行など）なら 1 行縮める。
fn trim_vertical_header(book: &Book, sheet: usize, col: u32, start: u32, end: u32) -> u32 {
    if start >= end {
        return start;
    }
    let top_pos = Pos::new(start, col);
    let next_pos = Pos::new(start + 1, col);
    if is_vertical_header_cell(book, sheet, top_pos, next_pos, end) { start + 1 } else { start }
}

fn is_vertical_header_cell(
    book: &Book,
    sheet: usize,
    top_pos: Pos,
    next_pos: Pos,
    end_row: u32,
) -> bool {
    let Some(sheet_data) = book.sheets.get(sheet) else {
        return false;
    };
    // 数式セルは見出しではない。
    if sheet_data.formulas.contains(&top_pos) {
        return false;
    }
    let col = top_pos.column;
    let start = top_pos.row;

    // 1. 書式の違い（太字・塗り・下線）。
    let style = book.style(sheet);
    if !style.is_empty() {
        let s_top = style.get(top_pos);
        let s_next = style.get(next_pos);
        if (s_top.bold && !s_next.bold)
            || (s_top.fill.is_some() && s_top.fill != s_next.fill)
            || (s_top.borders.bottom.kind != BorderKind::None
                && s_next.borders.bottom.kind == BorderKind::None)
        {
            return true;
        }
    }

    // 2. 表示形式の違い（先頭だけ日付・年表記・標準など）。
    let fmt_top = cell_format(book, sheet, top_pos);
    let fmt_next = cell_format(book, sheet, next_pos);
    if fmt_top.is_some_and(format::is_date) && !fmt_next.is_some_and(format::is_date) {
        return true;
    }
    if fmt_top.is_some_and(|f| f.contains('年') || f.contains('月') || f.contains('期'))
        && !fmt_next.is_some_and(|f| f.contains('年') || f.contains('月') || f.contains('期'))
    {
        return true;
    }

    let at_block_top = start == 1 || !is_non_empty(book, sheet, Pos::new(start - 1, col));

    // 3. 同じ行の他の列が「文字見出し＋その下が数値」なら、この行全体が見出し行。
    if at_block_top {
        let scan_left = col.saturating_sub(4).max(1);
        let scan_right = col.saturating_add(4).min(MAX_COLUMNS);
        let neighbor_row_is_header = (scan_left..=scan_right).any(|c| {
            if c == col {
                return false;
            }
            matches!(book.value(sheet, Pos::new(start, c)), Value::Text(t) if !t.trim().is_empty())
                && numeric_value(book, sheet, Pos::new(start + 1, c)).is_some()
        });
        if neighbor_row_is_header {
            return true;
        }
    }

    // 4. 年（2024 など）の判定。
    let Some(year) = numeric_value(book, sheet, top_pos).and_then(as_integer_year) else {
        return false;
    };

    // 隣に連続する年（2024 | 2025）がある。
    let adjacent_year = [col.checked_sub(1), (col < MAX_COLUMNS).then_some(col + 1)]
        .into_iter()
        .flatten()
        .filter(|&c| c >= 1)
        .any(|c| {
            numeric_value(book, sheet, Pos::new(start, c))
                .and_then(as_integer_year)
                .is_some_and(|other| other.abs_diff(year) == 1)
        });
    if adjacent_year {
        return true;
    }

    // 上に空行がある（または1行目）かつ、下のデータに年以外の値が含まれる。
    if !at_block_top {
        return false;
    }
    let sample_end = end_row.min(start + 16);
    let has_non_year_below = (start + 1..=sample_end).any(|r| {
        numeric_value(book, sheet, Pos::new(r, col)).is_some_and(|v| as_integer_year(v).is_none())
    });
    if !has_non_year_below {
        return false;
    }

    // 表示形式が先頭だけ標準で下がカンマ/通貨/パーセント。
    if fmt_top.is_none_or(format::is_general) && fmt_next.is_some_and(has_numeric_format) {
        return true;
    }

    // 左に見出しらしい言葉（「項目」「部門」など）がある。
    let left_is_header_word = (1..col).rev().take(4).any(|c| {
        effective_text(book, sheet, Pos::new(start, c))
            .is_some_and(|t| is_key_or_header_label(&normalize_label(&t)))
    });
    if left_is_header_word {
        return true;
    }

    // 他の根拠がなくても、2000〜2050 の切りの良くない年（2024 など）が先頭にある。
    (2000..=2050).contains(&year) && !year.is_multiple_of(50)
}

/// 横範囲の左端列が見出し列（年 2024・No・ID など）なら 1 列縮める。
fn trim_horizontal_header(book: &Book, sheet: usize, row: u32, start: u32, end: u32) -> u32 {
    if start >= end {
        return start;
    }
    let left_pos = Pos::new(row, start);
    let next_pos = Pos::new(row, start + 1);
    if is_horizontal_header_cell(book, sheet, left_pos, next_pos) { start + 1 } else { start }
}

fn is_horizontal_header_cell(book: &Book, sheet: usize, left_pos: Pos, next_pos: Pos) -> bool {
    let Some(sheet_data) = book.sheets.get(sheet) else {
        return false;
    };
    if sheet_data.formulas.contains(&left_pos) {
        return false;
    }
    let row = left_pos.row;
    let col = left_pos.column;

    // 1. 左端の列見出しが「年」「No」「ID」などの識別子列。
    if let Some(col_hdr) = find_col_header_simple(book, sheet, left_pos)
        && is_index_column_label(&col_hdr.norm)
    {
        return true;
    }

    // 2. 書式の違い（太字・塗り・右罫線）。
    let style = book.style(sheet);
    if !style.is_empty() {
        let s_left = style.get(left_pos);
        let s_next = style.get(next_pos);
        if (s_left.bold && !s_next.bold)
            || (s_left.fill.is_some() && s_left.fill != s_next.fill)
            || (s_left.borders.right.kind != BorderKind::None
                && s_next.borders.right.kind == BorderKind::None)
        {
            return true;
        }
    }

    // 3. 縦に連続する年（A2=2024, A3=2025 など）。
    if let Some(year) = numeric_value(book, sheet, left_pos).and_then(as_integer_year) {
        let vertical_year = [row.checked_sub(1), (row < MAX_ROWS).then_some(row + 1)]
            .into_iter()
            .flatten()
            .filter(|&r| r >= 1)
            .any(|r| {
                numeric_value(book, sheet, Pos::new(r, col))
                    .and_then(as_integer_year)
                    .is_some_and(|other| other.abs_diff(year) == 1)
            });
        if vertical_year {
            return true;
        }
    }

    false
}

/// 同じ行の左にある見出しを探す。
fn find_row_heading(book: &Book, sheet: usize, at: Pos) -> Option<Heading> {
    if at.column <= 1 {
        return None;
    }
    let min_col = at.column.saturating_sub(MAX_SCAN_COLS).max(1);
    let mut nearest_text: Option<Heading> = None;

    for col in (min_col..at.column).rev() {
        let pos = Pos::new(at.row, col);
        if let Some(heading) = heading_at(book, sheet, pos) {
            if heading.kind.is_some() {
                return Some(heading);
            }
            if nearest_text.is_none() {
                nearest_text = Some(heading);
            }
        }
    }
    nearest_text
}

/// 同じ列の上にある見出しを探す。
fn find_col_heading(book: &Book, sheet: usize, at: Pos, up_span: &NumSpan) -> Option<Heading> {
    if at.row <= 1 {
        return None;
    }
    match *up_span {
        NumSpan::Truncated => return None,
        NumSpan::Found { start, .. } => {
            // 数値範囲の直上（最大2行上まで）を見る。
            if start > 1 {
                if let Some(h) = heading_at(book, sheet, Pos::new(start - 1, at.column)) {
                    return Some(h);
                }
                if start > 2
                    && !is_non_empty(book, sheet, Pos::new(start - 1, at.column))
                    && let Some(h) = heading_at(book, sheet, Pos::new(start - 2, at.column))
                {
                    return Some(h);
                }
            }
            return None;
        }
        NumSpan::None => {}
    }

    find_col_header_simple(book, sheet, at)
}

/// 数値範囲がないセルの上から列見出しを探す（直上、または隣列にデータが続く範囲の上端）。
fn find_col_header_simple(book: &Book, sheet: usize, at: Pos) -> Option<Heading> {
    if at.row <= 1 {
        return None;
    }
    let above = Pos::new(at.row - 1, at.column);
    if let Some(h) = heading_at(book, sheet, above) {
        return Some(h);
    }
    if is_non_empty(book, sheet, above) {
        // 直上が数値なら上へたどる（最大 MAX_HEADER_LOOKBACK 行）。
        let min_row = at.row.saturating_sub(MAX_HEADER_LOOKBACK).max(1);
        for row in (min_row..at.row).rev() {
            let pos = Pos::new(row, at.column);
            if let Some(h) = heading_at(book, sheet, pos) {
                return Some(h);
            }
            if !is_non_empty(book, sheet, pos) {
                break;
            }
        }
        return None;
    }

    // 直上が空のときは、左右どちらかの隣列にデータが途切れず続いている間だけ上へ探す。
    let min_row = at.row.saturating_sub(MAX_HEADER_LOOKBACK).max(1);
    for row in (min_row..at.row).rev() {
        let pos = Pos::new(row, at.column);
        if let Some(h) = heading_at(book, sheet, pos) {
            return Some(h);
        }
        if is_non_empty(book, sheet, pos) {
            break;
        }
        let neighbor_filled = (at.column > 1
            && is_non_empty(book, sheet, Pos::new(row, at.column - 1)))
            || (at.column < MAX_COLUMNS && is_non_empty(book, sheet, Pos::new(row, at.column + 1)));
        if !neighbor_filled {
            break;
        }
    }
    None
}

// ---- 候補の生成 ----

struct Candidate {
    score: i32,
    formula: String,
}

fn push_candidate(out: &mut Vec<Candidate>, score: i32, formula: String) {
    out.push(Candidate { score, formula });
}

/// となり（上・左）の数式を相対参照でずらして候補にする。
fn collect_neighbor_candidates(
    book: &Book,
    sheet: usize,
    at: Pos,
    row_heading: Option<&Heading>,
    col_heading: Option<&Heading>,
    out: &mut Vec<Candidate>,
) {
    // 上のセルから下へ写す。
    if at.row > 1 {
        let up = Pos::new(at.row - 1, at.column);
        let up_row_kind = find_row_heading(book, sheet, up).and_then(|h| h.kind);
        let at_row_kind = row_heading.and_then(|h| h.kind);
        // 集計行に通常行の数式を写さない（同じ種類の集計行どうしならよい）。
        let row_conflict =
            at_row_kind.is_some_and(HeadingKind::is_aggregate) && at_row_kind != up_row_kind;
        if !row_conflict
            && let Some(src) = book.formula(sheet, up)
            && let Some(translated) = safe_translate_neighbor(book, sheet, &src, up, at)
        {
            let mut score = 92;
            // 2つ上も同じ形なら確信を上げる。
            if at.row > 2 {
                let up2 = Pos::new(at.row - 2, at.column);
                if let Some(src2) = book.formula(sheet, up2)
                    && refs::translate(&src2, up2, up) == src
                {
                    score = 112;
                }
            }
            push_candidate(out, score, translated);
        }
    }

    // 左のセルから右へ写す。
    if at.column > 1 {
        let left = Pos::new(at.row, at.column - 1);
        let left_col_kind = find_col_header_simple(book, sheet, left).and_then(|h| h.kind);
        let at_col_kind = col_heading.and_then(|h| h.kind);
        // 列見出しが別の計算（合計・割合・前年比・消費税など）を指すなら左から写さない。
        let col_conflict = at_col_kind.is_some() && at_col_kind != left_col_kind;
        if !col_conflict
            && let Some(src) = book.formula(sheet, left)
            && let Some(translated) = safe_translate_neighbor(book, sheet, &src, left, at)
        {
            let mut score = 92;
            if at.column > 2 {
                let left2 = Pos::new(at.row, at.column - 2);
                if let Some(src2) = book.formula(sheet, left2)
                    && refs::translate(&src2, left2, left) == src
                {
                    score = 112;
                }
            }
            push_candidate(out, score, translated);
        }
    }
}

/// となりの数式を `from` → `to` へ安全に写せるか確かめ、写した式を返す。
fn safe_translate_neighbor(
    book: &Book,
    sheet: usize,
    src: &str,
    from: Pos,
    to: Pos,
) -> Option<String> {
    let dr = i64::from(to.row) - i64::from(from.row);
    let dc = i64::from(to.column) - i64::from(from.column);
    let mut ref_count = 0usize;
    let mut wrapped = false;
    let mut absorbs_source = false;
    let mut moved_refs: Vec<(usize, Shape)> = Vec::new();
    let mut any_moved = false;

    let move_line = |line: Line, delta: i64, limit: u32| -> Option<Line> {
        if line.fixed {
            return Some(line);
        }
        let next = i64::from(line.at) + delta;
        if !(1..=i64::from(limit)).contains(&next) {
            return None;
        }
        Some(Line { at: next as u32, fixed: false })
    };

    let _ = refs::rewrite(src, |found| {
        let shape = found.shape?;
        ref_count += 1;
        if found.external || found.last_sheet.is_some() {
            return None;
        }
        let target_sheet = match &found.sheet {
            Some(name) => book.sheet_index(name),
            None => Some(sheet),
        };
        let Some(moved) =
            shape.map(|r| move_line(r, dr, MAX_ROWS), |c| move_line(c, dc, MAX_COLUMNS))
        else {
            wrapped = true;
            return None;
        };
        if moved != shape {
            any_moved = true;
            if let Some(target_sheet) = target_sheet {
                // 範囲参照が写し元自身を巻き込む形（縦 SUM を下へ写すなど）は拒む。
                if target_sheet == sheet
                    && !matches!(moved, Shape::Cell { .. })
                    && shape_contains(moved, from)
                {
                    absorbs_source = true;
                }
                moved_refs.push((target_sheet, moved));
            }
        }
        None
    });

    if ref_count == 0 || wrapped || absorbs_source || !any_moved {
        return None;
    }

    // 動いた先の参照がすべて空なら、まだデータのない行・列なので出さない。
    if !moved_refs.is_empty()
        && !moved_refs.iter().any(|(s, shape)| shape_has_non_empty(book, *s, *shape))
    {
        return None;
    }

    let translated = refs::translate(src, from, to);
    if translated.contains("#REF!") {
        return None;
    }
    Some(translated)
}

fn shape_contains(shape: Shape, pos: Pos) -> bool {
    let area = crate::layout::Area::from(shape);
    area.contains(pos)
}

fn shape_has_non_empty(book: &Book, sheet: usize, shape: Shape) -> bool {
    match shape {
        Shape::Cell { row, column } => is_non_empty(book, sheet, Pos::new(row.at, column.at)),
        Shape::Area { rows, columns } => {
            let r0 = rows[0].at.min(rows[1].at);
            let r1 = rows[0].at.max(rows[1].at);
            let c0 = columns[0].at.min(columns[1].at);
            let c1 = columns[0].at.max(columns[1].at);
            // 広すぎる範囲は先頭と末尾の一部だけ見る。
            let r_cap = r1.min(r0.saturating_add(64));
            let c_cap = c1.min(c0.saturating_add(32));
            for r in r0..=r_cap {
                for c in c0..=c_cap {
                    if is_non_empty(book, sheet, Pos::new(r, c)) {
                        return true;
                    }
                }
            }
            is_non_empty(book, sheet, Pos::new(r1, c1))
        }
        Shape::Rows(_) | Shape::Columns(_) => true,
    }
}

/// 金額・小計の列で、左の「単価」「数量」の列を掛ける式を作る。
fn collect_amount_candidate(
    book: &Book,
    sheet: usize,
    at: Pos,
    row_heading: Option<&Heading>,
    col_heading: Option<&Heading>,
    out: &mut Vec<Candidate>,
) -> bool {
    // 行見出しが合計・平均などの集計行なら単価×数量にしない。
    if row_heading.and_then(|h| h.kind).is_some_and(HeadingKind::is_aggregate) {
        return false;
    }
    let Some(col_h) = col_heading else { return false };
    let amount_like = matches!(
        col_h.kind,
        Some(HeadingKind::Amount | HeadingKind::Aggregate(AggKind::Subtotal | AggKind::Sum))
    );
    if !amount_like || at.column < 3 {
        return false;
    }
    let header_row = col_h.pos.row;
    let min_col = at.column.saturating_sub(16).max(1);
    let mut price_col = None;
    let mut qty_col = None;
    for col in (min_col..at.column).rev() {
        let Some(text) = effective_text(book, sheet, Pos::new(header_row, col)) else {
            continue;
        };
        let norm = normalize_label(&text);
        if price_col.is_none() && is_price_label(&norm) {
            price_col = Some(col);
        } else if qty_col.is_none() && is_quantity_label(&norm) {
            qty_col = Some(col);
        }
    }
    let (Some(p_col), Some(q_col)) = (price_col, qty_col) else {
        return false;
    };
    let p_pos = Pos::new(at.row, p_col);
    let q_pos = Pos::new(at.row, q_col);
    if non_date_number(book, sheet, p_pos).is_none()
        || non_date_number(book, sheet, q_pos).is_none()
    {
        return false;
    }
    let (first, second) = if p_col < q_col { (p_pos, q_pos) } else { (q_pos, p_pos) };
    push_candidate(out, 105, format!("={first}*{second}"));
    true
}

/// 集計（合計・小計・平均・件数・最大・最小）の候補を作る。
#[allow(clippy::too_many_arguments)]
fn collect_aggregate_candidates(
    book: &Book,
    sheet: usize,
    at: Pos,
    row_heading: Option<&Heading>,
    col_heading: Option<&Heading>,
    up_span: &NumSpan,
    left_span: &NumSpan,
    suppress_horizontal_sum: bool,
    out: &mut Vec<Candidate>,
) {
    let row_agg = row_heading.and_then(|h| match h.kind {
        Some(HeadingKind::Aggregate(a)) => Some(a),
        Some(HeadingKind::TaxIncludedTotal(_)) => Some(AggKind::Sum),
        _ => None,
    });
    let col_agg = col_heading.and_then(|h| match h.kind {
        Some(HeadingKind::Aggregate(a)) => Some(a),
        Some(HeadingKind::TaxIncludedTotal(_)) => Some(AggKind::Sum),
        _ => None,
    });

    let mut emitted_vertical = false;
    let mut emitted_horizontal = false;

    if let Some(agg) = row_agg
        && let Some(formula) = build_vertical_aggregate(book, sheet, at, agg, up_span)
    {
        push_candidate(out, 100, formula);
        emitted_vertical = true;
    }

    if let Some(agg) = col_agg
        && !(suppress_horizontal_sum && matches!(agg, AggKind::Sum | AggKind::Subtotal))
        && let Some(formula) = build_horizontal_aggregate(book, sheet, at, agg, left_span)
    {
        // 行・列の両方に同じ集計見出しがあるときは、縦と横の両方を候補に残す。
        let score = if emitted_vertical { 98 } else { 100 };
        push_candidate(out, score, formula);
        emitted_horizontal = true;
    }

    // 見出しの向きの範囲がないとき、反対側に十分な数値範囲があれば補助候補にする。
    if !emitted_vertical
        && !emitted_horizontal
        && let Some(agg) = row_agg
        && !suppress_horizontal_sum
        && let Some(formula) = build_horizontal_aggregate(book, sheet, at, agg, left_span)
    {
        push_candidate(out, 85, formula);
    } else if !emitted_vertical
        && !emitted_horizontal
        && let Some(agg) = col_agg
        && let Some(formula) = build_vertical_aggregate(book, sheet, at, agg, up_span)
    {
        push_candidate(out, 85, formula);
    }
}

fn build_vertical_aggregate(
    book: &Book,
    sheet: usize,
    at: Pos,
    agg: AggKind,
    up_span: &NumSpan,
) -> Option<String> {
    let col = at.column;
    match agg {
        AggKind::Sum | AggKind::Subtotal => {
            let NumSpan::Found { start, end } = *up_span else { return None };
            if is_date_column_range(book, sheet, col, start, end) {
                return None;
            }
            build_vertical_sum(book, sheet, col, start, end, agg == AggKind::Subtotal)
        }
        AggKind::Average | AggKind::Max | AggKind::Min => {
            let NumSpan::Found { start, end } = *up_span else { return None };
            if agg == AggKind::Average && is_date_column_range(book, sheet, col, start, end) {
                return None;
            }
            let end = strip_trailing_vertical_summaries(book, sheet, col, start, end)?;
            if end <= start {
                return None;
            }
            let func = match agg {
                AggKind::Average => "AVERAGE",
                AggKind::Max => "MAX",
                AggKind::Min => "MIN",
                _ => return None,
            };
            Some(format!("={func}({}:{})", Pos::new(start, col), Pos::new(end, col)))
        }
        AggKind::Count => {
            if let NumSpan::Found { start, end } = *up_span {
                let end = strip_trailing_vertical_summaries(book, sheet, col, start, end)?;
                if end > start {
                    return Some(format!(
                        "=COUNT({}:{})",
                        Pos::new(start, col),
                        Pos::new(end, col)
                    ));
                }
            }
            // 数値がなければ、上に続く文字の範囲を COUNTA で数える。
            let (start, end) = scan_vertical_texts(book, sheet, col, at.row.checked_sub(1)?)?;
            if end > start {
                Some(format!("=COUNTA({}:{})", Pos::new(start, col), Pos::new(end, col)))
            } else {
                None
            }
        }
    }
}

fn build_horizontal_aggregate(
    book: &Book,
    sheet: usize,
    at: Pos,
    agg: AggKind,
    left_span: &NumSpan,
) -> Option<String> {
    let row = at.row;
    match agg {
        AggKind::Sum | AggKind::Subtotal => {
            let NumSpan::Found { start, end } = *left_span else { return None };
            build_horizontal_sum(book, sheet, row, start, end, agg == AggKind::Subtotal)
        }
        AggKind::Average | AggKind::Max | AggKind::Min => {
            let NumSpan::Found { start, end } = *left_span else { return None };
            let end = strip_trailing_horizontal_summaries(book, sheet, row, start, end)?;
            if end <= start {
                return None;
            }
            let func = match agg {
                AggKind::Average => "AVERAGE",
                AggKind::Max => "MAX",
                AggKind::Min => "MIN",
                _ => return None,
            };
            Some(format!("={func}({}:{})", Pos::new(row, start), Pos::new(row, end)))
        }
        AggKind::Count => {
            let NumSpan::Found { start, end } = *left_span else { return None };
            let end = strip_trailing_horizontal_summaries(book, sheet, row, start, end)?;
            if end > start {
                Some(format!("=COUNT({}:{})", Pos::new(row, start), Pos::new(row, end)))
            } else {
                None
            }
        }
    }
}

fn is_date_column_range(book: &Book, sheet: usize, col: u32, start: u32, end: u32) -> bool {
    if book.column_kind(sheet, col) == ColumnKind::Date {
        return true;
    }
    let sample_end = end.min(start.saturating_add(8));
    (start..=sample_end).all(|r| is_date_cell(book, sheet, Pos::new(r, col)))
}

fn scan_vertical_texts(book: &Book, sheet: usize, col: u32, start_row: u32) -> Option<(u32, u32)> {
    let mut row = start_row;
    let mut steps = 0u32;
    let mut top = start_row;
    let mut found = false;
    while row >= 1 {
        let pos = Pos::new(row, col);
        if matches!(book.value(sheet, pos), Value::Text(t) if !t.trim().is_empty()) {
            found = true;
            top = row;
        } else {
            break;
        }
        steps += 1;
        if row == 1 {
            break;
        }
        if steps >= MAX_SCAN_ROWS {
            let above = book.value(sheet, Pos::new(row - 1, col));
            if matches!(above, Value::Text(t) if !t.trim().is_empty()) {
                return None;
            }
            break;
        }
        row -= 1;
    }
    if !found {
        return None;
    }
    // 1行目が見出しらしく、2行目以降にも文字があるなら1行目を外す。
    if top < start_row
        && effective_text(book, sheet, Pos::new(top, col))
            .is_some_and(|t| is_key_or_header_label(&normalize_label(&t)))
    {
        top += 1;
    }
    Some((top, start_row))
}

/// 範囲内の既存の SUM / SUBTOTAL を見つけ、二重計上せずに縦の SUM 式を作る。
fn build_vertical_sum(
    book: &Book,
    sheet: usize,
    col: u32,
    start: u32,
    end: u32,
    is_subtotal: bool,
) -> Option<String> {
    let end = strip_trailing_non_sum_summaries_vertical(book, sheet, col, start, end)?;
    let formulas = &book.sheets.get(sheet)?.formulas;
    let mut subtotals: Vec<(u32, Vec<(u32, u32)>)> = Vec::new();
    for &pos in formulas.range(Pos::new(start, 1)..=Pos::new(end, MAX_COLUMNS)) {
        if pos.column != col {
            continue;
        }
        if let Some(spans) = sum_covered_rows(book, sheet, pos) {
            subtotals.push((pos.row, spans));
        }
    }

    if subtotals.is_empty() {
        return (end > start)
            .then(|| format!("=SUM({}:{})", Pos::new(start, col), Pos::new(end, col)));
    }

    // 「小計」なら、直前の小計・合計のすぐ下から末尾までを合計する。
    if is_subtotal {
        let &(last_sub, _) = subtotals.last()?;
        let seg_start = last_sub + 1;
        return (end > seg_start)
            .then(|| format!("=SUM({}:{})", Pos::new(seg_start, col), Pos::new(end, col)));
    }

    // 「合計」「総計」：既存の小計が覆っている行を除き、残った小計や未集計行だけを足す。
    let mut covered = BTreeSet::new();
    for (_, spans) in &subtotals {
        for &(r0, r1) in spans {
            let lo = r0.max(start);
            let hi = r1.min(end);
            for r in lo..=hi {
                covered.insert(r);
            }
        }
    }
    let segments = uncovered_segments(start, end, &covered);
    let total_cells: u32 = segments.iter().map(|(a, b)| b - a + 1).sum();
    if total_cells < 2 || segments.len() > MAX_SUM_SEGMENTS {
        return None;
    }
    let parts: Vec<String> = segments
        .into_iter()
        .map(|(a, b)| {
            if a == b {
                Pos::new(a, col).to_string()
            } else {
                format!("{}:{}", Pos::new(a, col), Pos::new(b, col))
            }
        })
        .collect();
    Some(format!("=SUM({})", parts.join(",")))
}

/// 範囲内の既存の SUM / SUBTOTAL を見つけ、二重計上せずに横の SUM 式を作る。
fn build_horizontal_sum(
    book: &Book,
    sheet: usize,
    row: u32,
    start: u32,
    end: u32,
    is_subtotal: bool,
) -> Option<String> {
    let end = strip_trailing_non_sum_summaries_horizontal(book, sheet, row, start, end)?;
    let formulas = &book.sheets.get(sheet)?.formulas;
    let mut subtotals: Vec<(u32, Vec<(u32, u32)>)> = Vec::new();
    for &pos in formulas.range(Pos::new(row, start)..=Pos::new(row, end)) {
        if let Some(spans) = sum_covered_cols(book, sheet, pos) {
            subtotals.push((pos.column, spans));
        }
    }

    if subtotals.is_empty() {
        return (end > start)
            .then(|| format!("=SUM({}:{})", Pos::new(row, start), Pos::new(row, end)));
    }

    if is_subtotal {
        let &(last_sub, _) = subtotals.last()?;
        let seg_start = last_sub + 1;
        return (end > seg_start)
            .then(|| format!("=SUM({}:{})", Pos::new(row, seg_start), Pos::new(row, end)));
    }

    let mut covered = BTreeSet::new();
    for (_, spans) in &subtotals {
        for &(c0, c1) in spans {
            let lo = c0.max(start);
            let hi = c1.min(end);
            for c in lo..=hi {
                covered.insert(c);
            }
        }
    }
    let segments = uncovered_segments(start, end, &covered);
    let total_cells: u32 = segments.iter().map(|(a, b)| b - a + 1).sum();
    if total_cells < 2 || segments.len() > MAX_SUM_SEGMENTS {
        return None;
    }
    let parts: Vec<String> = segments
        .into_iter()
        .map(|(a, b)| {
            if a == b {
                Pos::new(row, a).to_string()
            } else {
                format!("{}:{}", Pos::new(row, a), Pos::new(row, b))
            }
        })
        .collect();
    Some(format!("=SUM({})", parts.join(",")))
}

fn uncovered_segments(start: u32, end: u32, covered: &BTreeSet<u32>) -> Vec<(u32, u32)> {
    let mut segments = Vec::new();
    let mut seg_start: Option<u32> = None;
    for line in start..=end {
        if covered.contains(&line) {
            if let Some(s) = seg_start.take() {
                segments.push((s, line - 1));
            }
        } else if seg_start.is_none() {
            seg_start = Some(line);
        }
    }
    if let Some(s) = seg_start {
        segments.push((s, end));
    }
    segments
}

/// セルの数式が自列の SUM / SUBTOTAL なら、それが覆う行の区間を返す。
fn sum_covered_rows(book: &Book, sheet: usize, pos: Pos) -> Option<Vec<(u32, u32)>> {
    let text = book.formula(sheet, pos)?;
    let tree = parse(&text).ok()?;
    let args = sum_like_args(&tree)?;
    let mut spans = Vec::new();
    for arg in args {
        collect_same_col_spans(book, sheet, pos.column, arg, &mut spans);
    }
    (!spans.is_empty()).then_some(spans)
}

/// セルの数式が自行の SUM / SUBTOTAL なら、それが覆う列の区間を返す。
fn sum_covered_cols(book: &Book, sheet: usize, pos: Pos) -> Option<Vec<(u32, u32)>> {
    let text = book.formula(sheet, pos)?;
    let tree = parse(&text).ok()?;
    let args = sum_like_args(&tree)?;
    let mut spans = Vec::new();
    for arg in args {
        collect_same_row_spans(book, sheet, pos.row, arg, &mut spans);
    }
    (!spans.is_empty()).then_some(spans)
}

fn sum_like_args(tree: &ASTNode) -> Option<&[ASTNode]> {
    let ASTNodeType::Function { name, args } = &tree.node_type else {
        return None;
    };
    let upper = name.to_ascii_uppercase();
    let clean = upper.trim_start_matches("_XLFN.");
    match clean {
        "SUM" => Some(args.as_slice()),
        "SUBTOTAL" if args.len() >= 2 => {
            // SUBTOTAL の第1引数が 9 または 109（SUM）のとき合計とみなす。
            let is_sum_code = match &args[0].node_type {
                ASTNodeType::Literal(lit) => {
                    matches!(Value::from(lit.clone()), Value::Number(n) if n == 9.0 || n == 109.0)
                }
                _ => false,
            };
            is_sum_code.then_some(&args[1..])
        }
        _ => None,
    }
}

fn is_summary_formula(book: &Book, sheet: usize, pos: Pos, include_sum: bool) -> bool {
    let Some(text) = book.formula(sheet, pos) else {
        return false;
    };
    let Ok(tree) = parse(&text) else {
        return false;
    };
    let ASTNodeType::Function { name, .. } = &tree.node_type else {
        return false;
    };
    let upper = name.to_ascii_uppercase();
    let clean = upper.trim_start_matches("_XLFN.");
    match clean {
        "SUM" | "SUBTOTAL" => include_sum,
        "AVERAGE" | "COUNT" | "COUNTA" | "MAX" | "MIN" | "MEDIAN" => true,
        _ => false,
    }
}

fn strip_trailing_vertical_summaries(
    book: &Book,
    sheet: usize,
    col: u32,
    start: u32,
    mut end: u32,
) -> Option<u32> {
    while end >= start && is_summary_formula(book, sheet, Pos::new(end, col), true) {
        if end == start {
            return None;
        }
        end -= 1;
    }
    Some(end)
}

fn strip_trailing_horizontal_summaries(
    book: &Book,
    sheet: usize,
    row: u32,
    start: u32,
    mut end: u32,
) -> Option<u32> {
    while end >= start && is_summary_formula(book, sheet, Pos::new(row, end), true) {
        if end == start {
            return None;
        }
        end -= 1;
    }
    Some(end)
}

fn strip_trailing_non_sum_summaries_vertical(
    book: &Book,
    sheet: usize,
    col: u32,
    start: u32,
    mut end: u32,
) -> Option<u32> {
    while end >= start && is_summary_formula(book, sheet, Pos::new(end, col), false) {
        if end == start {
            return None;
        }
        end -= 1;
    }
    Some(end)
}

fn strip_trailing_non_sum_summaries_horizontal(
    book: &Book,
    sheet: usize,
    row: u32,
    start: u32,
    mut end: u32,
) -> Option<u32> {
    while end >= start && is_summary_formula(book, sheet, Pos::new(row, end), false) {
        if end == start {
            return None;
        }
        end -= 1;
    }
    Some(end)
}

fn is_same_sheet(book: &Book, sheet: usize, name: &Option<String>) -> bool {
    match name {
        None => true,
        Some(name) => book.sheet_index(name) == Some(sheet),
    }
}

fn collect_same_col_spans(
    book: &Book,
    sheet: usize,
    col: u32,
    node: &ASTNode,
    out: &mut Vec<(u32, u32)>,
) {
    let ASTNodeType::Reference { reference, .. } = &node.node_type else {
        return;
    };
    match reference {
        ReferenceType::Cell { sheet: s, row, col: c, .. }
            if is_same_sheet(book, sheet, s) && *c == col =>
        {
            out.push((*row, *row));
        }
        ReferenceType::Range {
            sheet: s,
            start_row: Some(r0),
            start_col: Some(c0),
            end_row: Some(r1),
            end_col: Some(c1),
            ..
        } if is_same_sheet(book, sheet, s) && *c0 == col && *c1 == col => {
            out.push(((*r0).min(*r1), (*r0).max(*r1)));
        }
        _ => {}
    }
}

fn collect_same_row_spans(
    book: &Book,
    sheet: usize,
    row: u32,
    node: &ASTNode,
    out: &mut Vec<(u32, u32)>,
) {
    let ASTNodeType::Reference { reference, .. } = &node.node_type else {
        return;
    };
    match reference {
        ReferenceType::Cell { sheet: s, row: r, col, .. }
            if is_same_sheet(book, sheet, s) && *r == row =>
        {
            out.push((*col, *col));
        }
        ReferenceType::Range {
            sheet: s,
            start_row: Some(r0),
            start_col: Some(c0),
            end_row: Some(r1),
            end_col: Some(c1),
            ..
        } if is_same_sheet(book, sheet, s) && *r0 == row && *r1 == row => {
            out.push(((*c0).min(*c1), (*c0).max(*c1)));
        }
        _ => {}
    }
}

/// 割合・前年比・消費税・税込・税抜・差・残高の候補を作る。
fn collect_formula_heading_candidates(
    book: &Book,
    sheet: usize,
    at: Pos,
    row_heading: Option<&Heading>,
    col_heading: Option<&Heading>,
    col_percent: bool,
    out: &mut Vec<Candidate>,
) {
    let row_is_agg = row_heading.and_then(|h| h.kind).is_some_and(HeadingKind::is_aggregate);
    let col_is_agg = col_heading.and_then(|h| h.kind).is_some_and(HeadingKind::is_aggregate);

    // 列見出しから（横のセルを参照する行計算）。
    if !row_is_agg
        && let Some(col_h) = col_heading
        && let Some(kind) = col_h.kind
    {
        let boost = if col_percent { 4 } else { 0 };
        match kind {
            HeadingKind::Ratio => {
                collect_ratio_for_column(book, sheet, at, 100 + boost, out);
            }
            HeadingKind::PeriodRatio { growth } => {
                collect_period_ratio_for_column(
                    book,
                    sheet,
                    at,
                    col_h.pos.row,
                    growth,
                    false,
                    100 + boost,
                    out,
                );
            }
            HeadingKind::TargetRatio => {
                collect_period_ratio_for_column(
                    book,
                    sheet,
                    at,
                    col_h.pos.row,
                    false,
                    true,
                    100 + boost,
                    out,
                );
            }
            HeadingKind::Tax(rate) => {
                if at.column > 1 {
                    let left = Pos::new(at.row, at.column - 1);
                    if non_date_number(book, sheet, left).is_some() {
                        push_candidate(out, 102, format!("={left}*{}", rate.tax_factor()));
                    }
                }
            }
            HeadingKind::TaxIncluded(rate) => {
                collect_tax_included_for_column(book, sheet, at, col_h.pos.row, rate, out);
            }
            HeadingKind::TaxExcluded(rate) => {
                if at.column > 1 {
                    let left = Pos::new(at.row, at.column - 1);
                    if non_date_number(book, sheet, left).is_some() {
                        push_candidate(out, 100, format!("={left}/{}", rate.gross_factor()));
                    }
                }
            }
            HeadingKind::Diff { first_minus_second, ambiguous } => {
                collect_diff_for_column(
                    book,
                    sheet,
                    at,
                    col_h.pos.row,
                    first_minus_second,
                    ambiguous,
                    out,
                );
            }
            HeadingKind::Balance => {
                collect_balance_for_column(book, sheet, at, col_h.pos.row, out);
            }
            HeadingKind::Aggregate(_) | HeadingKind::TaxIncludedTotal(_) | HeadingKind::Amount => {}
        }
    }

    // 行見出しから（上のセルを参照する列計算。請求書の消費税・税込合計など）。
    if !col_is_agg
        && let Some(row_h) = row_heading
        && let Some(kind) = row_h.kind
    {
        match kind {
            HeadingKind::Ratio => {
                collect_ratio_for_row(book, sheet, at, out);
            }
            HeadingKind::PeriodRatio { growth } => {
                collect_period_ratio_for_row(book, sheet, at, row_h.pos.column, growth, false, out);
            }
            HeadingKind::TargetRatio => {
                collect_period_ratio_for_row(book, sheet, at, row_h.pos.column, false, true, out);
            }
            HeadingKind::Tax(rate) => {
                if at.row > 1 {
                    let above = Pos::new(at.row - 1, at.column);
                    if non_date_number(book, sheet, above).is_some() {
                        push_candidate(out, 102, format!("={above}*{}", rate.tax_factor()));
                    }
                }
            }
            HeadingKind::TaxIncluded(rate) | HeadingKind::TaxIncludedTotal(rate) => {
                collect_tax_included_for_row(book, sheet, at, row_h.pos.column, rate, out);
            }
            HeadingKind::TaxExcluded(rate) => {
                if at.row > 1 {
                    let above = Pos::new(at.row - 1, at.column);
                    if non_date_number(book, sheet, above).is_some() {
                        push_candidate(out, 100, format!("={above}/{}", rate.gross_factor()));
                    }
                }
            }
            HeadingKind::Diff { first_minus_second, ambiguous } => {
                collect_diff_for_row(
                    book,
                    sheet,
                    at,
                    row_h.pos.column,
                    first_minus_second,
                    ambiguous,
                    out,
                );
            }
            HeadingKind::Aggregate(_) | HeadingKind::Balance | HeadingKind::Amount => {}
        }
    }
}

fn collect_ratio_for_column(
    book: &Book,
    sheet: usize,
    at: Pos,
    score: i32,
    out: &mut Vec<Candidate>,
) {
    if at.column <= 1 {
        return;
    }
    let Some(base_col) = (1..at.column)
        .rev()
        .take(4)
        .find(|&c| non_date_number(book, sheet, Pos::new(at.row, c)).is_some())
    else {
        return;
    };
    let base = Pos::new(at.row, base_col);
    // 同じ列の上下に合計セルがあればそれを使い、なければ列の範囲の SUM で割る。
    if let Some(total) = find_column_total_cell(book, sheet, base) {
        let col_str = column_name(total.column);
        push_candidate(out, score, format!("={base}/${col_str}${}", total.row));
        return;
    }
    if let Some((r0, r1)) = find_column_numeric_block(book, sheet, base)
        && r1 > r0
    {
        let col_str = column_name(base_col);
        push_candidate(out, score - 2, format!("={base}/SUM(${col_str}${r0}:${col_str}${r1})"));
    }
}

fn collect_ratio_for_row(book: &Book, sheet: usize, at: Pos, out: &mut Vec<Candidate>) {
    if at.row <= 1 {
        return;
    }
    let base = Pos::new(at.row - 1, at.column);
    if non_date_number(book, sheet, base).is_none() {
        return;
    }
    if let Some(total) = find_row_total_cell(book, sheet, base) {
        let col_str = column_name(total.column);
        push_candidate(out, 100, format!("={base}/${col_str}${}", total.row));
        return;
    }
    if let Some((c0, c1)) = find_row_numeric_block(book, sheet, base)
        && c1 > c0
    {
        let c0_str = column_name(c0);
        let c1_str = column_name(c1);
        let r = base.row;
        push_candidate(out, 98, format!("={base}/SUM(${c0_str}${r}:${c1_str}${r})"));
    }
}

/// `base` を含む列の合計セル（SUM/SUBTOTAL 数式、または「合計」行）を探す。
fn find_column_total_cell(book: &Book, sheet: usize, base: Pos) -> Option<Pos> {
    let col = base.column;
    // 下方向へ探す（合計行は表の下にあることが多い）。
    let max_down = base.row.saturating_add(MAX_SCAN_ROWS).min(MAX_ROWS);
    let mut r = base.row;
    while r < max_down {
        r += 1;
        let pos = Pos::new(r, col);
        let Some(val) = non_date_number(book, sheet, pos) else {
            break;
        };
        let is_sum_cell = sum_covered_rows(book, sheet, pos)
            .is_some_and(|spans| spans.iter().any(|&(a, b)| (a..=b).contains(&base.row)))
            || find_row_heading(book, sheet, pos)
                .and_then(|h| h.kind)
                .is_some_and(|k| matches!(k, HeadingKind::Aggregate(AggKind::Sum)));
        if is_sum_cell {
            return (val != 0.0).then_some(pos);
        }
    }
    // 上方向にも合計行がないか確認する。
    let min_up = base.row.saturating_sub(MAX_SCAN_ROWS).max(1);
    let mut r = base.row;
    while r > min_up {
        r -= 1;
        let pos = Pos::new(r, col);
        let Some(val) = non_date_number(book, sheet, pos) else {
            break;
        };
        let is_sum_cell = sum_covered_rows(book, sheet, pos)
            .is_some_and(|spans| spans.iter().any(|&(a, b)| (a..=b).contains(&base.row)))
            || find_row_heading(book, sheet, pos)
                .and_then(|h| h.kind)
                .is_some_and(|k| matches!(k, HeadingKind::Aggregate(AggKind::Sum)));
        if is_sum_cell {
            return (val != 0.0).then_some(pos);
        }
    }
    None
}

fn find_column_numeric_block(book: &Book, sheet: usize, base: Pos) -> Option<(u32, u32)> {
    let col = base.column;
    let mut top = base.row;
    let mut steps = 0u32;
    while top > 1 {
        let prev = Pos::new(top - 1, col);
        if non_date_number(book, sheet, prev).is_none() {
            break;
        }
        steps += 1;
        if steps >= MAX_SCAN_ROWS {
            return None;
        }
        top -= 1;
    }
    let mut bottom = base.row;
    while bottom < MAX_ROWS {
        let next = Pos::new(bottom + 1, col);
        if non_date_number(book, sheet, next).is_none() {
            break;
        }
        steps += 1;
        if steps >= MAX_SCAN_ROWS {
            return None;
        }
        bottom += 1;
    }
    let start = trim_vertical_header(book, sheet, col, top, bottom);
    let end = strip_trailing_vertical_summaries(book, sheet, col, start, bottom)?;
    (start <= base.row && base.row <= end).then_some((start, end))
}

fn find_row_total_cell(book: &Book, sheet: usize, base: Pos) -> Option<Pos> {
    let row = base.row;
    let max_right = base.column.saturating_add(MAX_SCAN_COLS).min(MAX_COLUMNS);
    let mut c = base.column;
    while c < max_right {
        c += 1;
        let pos = Pos::new(row, c);
        let Some(val) = non_date_number(book, sheet, pos) else {
            break;
        };
        let is_sum_cell = sum_covered_cols(book, sheet, pos)
            .is_some_and(|spans| spans.iter().any(|&(a, b)| (a..=b).contains(&base.column)))
            || find_col_header_simple(book, sheet, pos)
                .and_then(|h| h.kind)
                .is_some_and(|k| matches!(k, HeadingKind::Aggregate(AggKind::Sum)));
        if is_sum_cell {
            return (val != 0.0).then_some(pos);
        }
    }
    None
}

fn find_row_numeric_block(book: &Book, sheet: usize, base: Pos) -> Option<(u32, u32)> {
    let row = base.row;
    let mut left = base.column;
    let mut steps = 0u32;
    while left > 1 {
        let prev = Pos::new(row, left - 1);
        if non_date_number(book, sheet, prev).is_none() {
            break;
        }
        steps += 1;
        if steps >= MAX_SCAN_COLS {
            return None;
        }
        left -= 1;
    }
    let mut right = base.column;
    while right < MAX_COLUMNS {
        let next = Pos::new(row, right + 1);
        if non_date_number(book, sheet, next).is_none() {
            break;
        }
        steps += 1;
        if steps >= MAX_SCAN_COLS {
            return None;
        }
        right += 1;
    }
    let start = trim_horizontal_header(book, sheet, row, left, right);
    let end = strip_trailing_horizontal_summaries(book, sheet, row, start, right)?;
    (start <= base.column && base.column <= end).then_some((start, end))
}

#[allow(clippy::too_many_arguments)]
fn collect_period_ratio_for_column(
    book: &Book,
    sheet: usize,
    at: Pos,
    header_row: u32,
    growth: bool,
    target_ratio: bool,
    score: i32,
    out: &mut Vec<Candidate>,
) {
    if at.column <= 1 {
        return;
    }
    let left1 = Pos::new(at.row, at.column - 1);
    if non_date_number(book, sheet, left1).is_none() {
        return;
    }
    // 左に2つ数値列が並んでいる形（前年 | 今年 | 前年比 など）。
    if at.column > 2 {
        let left2 = Pos::new(at.row, at.column - 2);
        if non_date_number(book, sheet, left2).is_some()
            && !is_horizontal_header_cell(book, sheet, left2, left1)
        {
            let (prev, curr) = order_period_pair(
                book,
                sheet,
                left2,
                left1,
                Pos::new(header_row, left2.column),
                Pos::new(header_row, left1.column),
            );
            push_period_ratio_formulas(prev, curr, growth, target_ratio, score, out);
            return;
        }
    }
    // 左の1列で縦に期間が並んでいる形（月 | 売上 | 前月比）。
    if at.row > 1 && at.row - 1 > header_row {
        let prev = Pos::new(at.row - 1, at.column - 1);
        if non_date_number(book, sheet, prev).is_some() {
            push_period_ratio_formulas(prev, left1, growth, target_ratio, score, out);
        }
    }
}

fn collect_period_ratio_for_row(
    book: &Book,
    sheet: usize,
    at: Pos,
    header_col: u32,
    growth: bool,
    target_ratio: bool,
    out: &mut Vec<Candidate>,
) {
    if at.row <= 2 {
        return;
    }
    let up1 = Pos::new(at.row - 1, at.column);
    let up2 = Pos::new(at.row - 2, at.column);
    if non_date_number(book, sheet, up1).is_none() || non_date_number(book, sheet, up2).is_none() {
        return;
    }
    let (prev, curr) = order_period_pair(
        book,
        sheet,
        up2,
        up1,
        Pos::new(up2.row, header_col),
        Pos::new(up1.row, header_col),
    );
    push_period_ratio_formulas(prev, curr, growth, target_ratio, 100, out);
}

fn order_period_pair(
    book: &Book,
    sheet: usize,
    first: Pos,
    second: Pos,
    first_hdr: Pos,
    second_hdr: Pos,
) -> (Pos, Pos) {
    let h1 = effective_text(book, sheet, first_hdr).map(|t| normalize_label(&t));
    let h2 = effective_text(book, sheet, second_hdr).map(|t| normalize_label(&t));
    let reversed_by_words = matches!(
        (h1.as_deref(), h2.as_deref()),
        (Some(a), Some(b)) if is_new_period_label(a) && is_old_period_label(b)
    );
    let reversed_by_year = match (
        extract_year_from_cell(book, sheet, first_hdr),
        extract_year_from_cell(book, sheet, second_hdr),
    ) {
        (Some(y1), Some(y2)) => y1 > y2,
        _ => false,
    };
    if reversed_by_words || reversed_by_year { (second, first) } else { (first, second) }
}

fn extract_year_from_cell(book: &Book, sheet: usize, pos: Pos) -> Option<u32> {
    if let Some(y) = numeric_value(book, sheet, pos).and_then(as_integer_year) {
        return Some(y);
    }
    let text = effective_text(book, sheet, pos)?;
    let norm = normalize_label(&text);
    let digits: String = norm.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() == 4 {
        let y = digits.parse::<u32>().ok()?;
        return (1900..=2100).contains(&y).then_some(y);
    }
    None
}

fn push_period_ratio_formulas(
    prev: Pos,
    curr: Pos,
    growth: bool,
    target_ratio: bool,
    score: i32,
    out: &mut Vec<Candidate>,
) {
    let ratio = format!("={curr}/{prev}");
    let change = format!("=({curr}-{prev})/{prev}");
    if target_ratio {
        push_candidate(out, score, ratio);
    } else if growth {
        push_candidate(out, score, change);
        push_candidate(out, score - 6, ratio);
    } else {
        push_candidate(out, score, ratio);
        push_candidate(out, score - 6, change);
    }
}

fn collect_tax_included_for_column(
    book: &Book,
    sheet: usize,
    at: Pos,
    header_row: u32,
    rate: TaxRate,
    out: &mut Vec<Candidate>,
) {
    if at.column <= 1 {
        return;
    }
    let left1 = Pos::new(at.row, at.column - 1);
    if non_date_number(book, sheet, left1).is_none() {
        return;
    }
    // 直前の列が「消費税」で、その左に金額があれば「金額+消費税」を優先。
    if at.column > 2 {
        let left2 = Pos::new(at.row, at.column - 2);
        let left1_is_tax = heading_at(book, sheet, Pos::new(header_row, left1.column))
            .and_then(|h| h.kind)
            .is_some_and(|k| matches!(k, HeadingKind::Tax(_)));
        if left1_is_tax && non_date_number(book, sheet, left2).is_some() {
            push_candidate(out, 102, format!("={left2}+{left1}"));
            push_candidate(out, 94, format!("={left2}*{}", rate.gross_factor()));
            return;
        }
    }
    push_candidate(out, 100, format!("={left1}*{}", rate.gross_factor()));
}

fn collect_tax_included_for_row(
    book: &Book,
    sheet: usize,
    at: Pos,
    header_col: u32,
    rate: TaxRate,
    out: &mut Vec<Candidate>,
) {
    if at.row <= 1 {
        return;
    }
    let up1 = Pos::new(at.row - 1, at.column);
    if non_date_number(book, sheet, up1).is_none() {
        return;
    }
    if at.row > 2 {
        let up2 = Pos::new(at.row - 2, at.column);
        let up1_is_tax = heading_at(book, sheet, Pos::new(up1.row, header_col))
            .and_then(|h| h.kind)
            .is_some_and(|k| matches!(k, HeadingKind::Tax(_)));
        if up1_is_tax && non_date_number(book, sheet, up2).is_some() {
            push_candidate(out, 102, format!("={up2}+{up1}"));
            return;
        }
    }
    push_candidate(out, 96, format!("={up1}*{}", rate.gross_factor()));
}

fn collect_diff_for_column(
    book: &Book,
    sheet: usize,
    at: Pos,
    header_row: u32,
    first_minus_second: bool,
    ambiguous: bool,
    out: &mut Vec<Candidate>,
) {
    if at.column <= 2 {
        return;
    }
    let left2 = Pos::new(at.row, at.column - 2);
    let left1 = Pos::new(at.row, at.column - 1);
    if non_date_number(book, sheet, left2).is_none()
        || non_date_number(book, sheet, left1).is_none()
        || is_horizontal_header_cell(book, sheet, left2, left1)
    {
        return;
    }
    push_diff_formulas(
        book,
        sheet,
        left2,
        left1,
        Pos::new(header_row, left2.column),
        Pos::new(header_row, left1.column),
        first_minus_second,
        ambiguous,
        out,
    );
}

fn collect_diff_for_row(
    book: &Book,
    sheet: usize,
    at: Pos,
    header_col: u32,
    first_minus_second: bool,
    ambiguous: bool,
    out: &mut Vec<Candidate>,
) {
    if at.row <= 2 {
        return;
    }
    let up2 = Pos::new(at.row - 2, at.column);
    let up1 = Pos::new(at.row - 1, at.column);
    if non_date_number(book, sheet, up2).is_none() || non_date_number(book, sheet, up1).is_none() {
        return;
    }
    push_diff_formulas(
        book,
        sheet,
        up2,
        up1,
        Pos::new(up2.row, header_col),
        Pos::new(up1.row, header_col),
        first_minus_second,
        ambiguous,
        out,
    );
}

#[allow(clippy::too_many_arguments)]
fn push_diff_formulas(
    book: &Book,
    sheet: usize,
    first: Pos,
    second: Pos,
    first_hdr: Pos,
    second_hdr: Pos,
    first_minus_second: bool,
    ambiguous: bool,
    out: &mut Vec<Candidate>,
) {
    let h1 = effective_text(book, sheet, first_hdr).map(|t| normalize_label(&t));
    let h2 = effective_text(book, sheet, second_hdr).map(|t| normalize_label(&t));
    let income_expense = matches!(
        (h1.as_deref(), h2.as_deref()),
        (Some(a), Some(b)) if is_income_label(a) && is_expense_label(b)
    );
    let old_new = matches!(
        (h1.as_deref(), h2.as_deref()),
        (Some(a), Some(b)) if is_old_period_label(a) && is_new_period_label(b)
    );
    let prefer_first_minus_second = first_minus_second || income_expense;
    let decided = first_minus_second || income_expense || old_new;

    let (primary, secondary) = if prefer_first_minus_second {
        (format!("={first}-{second}"), format!("={second}-{first}"))
    } else {
        (format!("={second}-{first}"), format!("={first}-{second}"))
    };
    push_candidate(out, 100, primary);
    if ambiguous && !decided {
        push_candidate(out, 92, secondary);
    }
}

fn collect_balance_for_column(
    book: &Book,
    sheet: usize,
    at: Pos,
    header_row: u32,
    out: &mut Vec<Candidate>,
) {
    if at.column <= 1 {
        return;
    }
    let above_balance = (at.row > header_row + 1)
        .then(|| Pos::new(at.row - 1, at.column))
        .filter(|&p| non_date_number(book, sheet, p).is_some());

    // 入金・出金の2列が左に並ぶ形。
    if at.column > 2 {
        let left2 = Pos::new(at.row, at.column - 2);
        let left1 = Pos::new(at.row, at.column - 1);
        let h2 = effective_text(book, sheet, Pos::new(header_row, left2.column))
            .map(|t| normalize_label(&t));
        let h1 = effective_text(book, sheet, Pos::new(header_row, left1.column))
            .map(|t| normalize_label(&t));
        if let (Some(a), Some(b)) = (h2.as_deref(), h1.as_deref()) {
            let pair = if is_income_label(a) && is_expense_label(b) {
                Some((left2, left1))
            } else if is_expense_label(a) && is_income_label(b) {
                Some((left1, left2))
            } else {
                None
            };
            if let Some((in_pos, out_pos)) = pair
                && (non_date_number(book, sheet, in_pos).is_some()
                    || non_date_number(book, sheet, out_pos).is_some())
            {
                let formula = match above_balance {
                    Some(prev) => format!("={prev}+{in_pos}-{out_pos}"),
                    None => format!("={in_pos}-{out_pos}"),
                };
                push_candidate(out, 100, formula);
                return;
            }
        }
    }

    // 左に1列（収支・金額）がある累計・残高。
    let left = Pos::new(at.row, at.column - 1);
    if non_date_number(book, sheet, left).is_some() {
        let formula = match above_balance {
            Some(prev) => format!("={prev}+{left}"),
            None => format!("={left}"),
        };
        push_candidate(out, 98, formula);
    }
}

// ---- 候補の検証・計算・順位付け ----

fn finalize_candidates(
    book: &Book,
    sheet: usize,
    at: Pos,
    candidates: Vec<Candidate>,
) -> Vec<Guess> {
    if candidates.is_empty() {
        return Vec::new();
    }
    // 同じ式が複数の手がかりから出たときは点数を上げてまとめる。
    let mut merged: Vec<(i32, usize, String)> = Vec::new();
    for (order, cand) in candidates.into_iter().enumerate() {
        if let Some(existing) = merged.iter_mut().find(|(_, _, f)| *f == cand.formula) {
            existing.0 = existing.0.max(cand.score) + 15;
        } else {
            merged.push((cand.score, order, cand.formula));
        }
    }
    merged.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut guesses = Vec::with_capacity(MAX_GUESSES);
    for (_, _, formula) in merged {
        if guesses.len() >= MAX_GUESSES {
            break;
        }
        if let Some(value) = evaluate_valid_candidate(book, sheet, at, &formula) {
            guesses.push(Guess { formula, value });
        }
    }
    guesses
}

fn evaluate_valid_candidate(book: &Book, sheet: usize, at: Pos, formula: &str) -> Option<Value> {
    if !formula.starts_with('=') || formula.contains("#REF!") {
        return None;
    }
    let tree = parse(formula).ok()?;
    if book.check_references(&tree).is_err() {
        return None;
    }
    if creates_cycle(book, sheet, at, &tree) {
        return None;
    }
    if has_bad_divisor(book, sheet, at, &tree) {
        return None;
    }
    let value = eval_ast(book, sheet, &tree, at);
    match &value {
        Value::Error(_) | Value::Empty => None,
        Value::Number(n) if !n.is_finite() => None,
        _ => Some(value),
    }
}

/// 候補の数式を `(sheet, at)` に置いたとき、直接または間接の循環参照になるか。
fn creates_cycle(book: &Book, sheet: usize, at: Pos, tree: &ASTNode) -> bool {
    let mut queue: Vec<(usize, Pos)> = Vec::new();
    let mut seen: HashSet<(usize, Pos)> = HashSet::new();
    let mut budget = MAX_CYCLE_NODES;

    if collect_formula_deps(book, sheet, (sheet, at), tree, &mut seen, &mut queue, &mut budget) {
        return true;
    }

    while let Some((s, p)) = queue.pop() {
        let Some(text) = book.formula(s, p) else {
            continue;
        };
        let Ok(sub_tree) = parse(&text) else {
            continue;
        };
        if collect_formula_deps(book, s, (sheet, at), &sub_tree, &mut seen, &mut queue, &mut budget)
        {
            return true;
        }
    }
    false
}

fn collect_formula_deps(
    book: &Book,
    home: usize,
    target: (usize, Pos),
    tree: &ASTNode,
    seen: &mut HashSet<(usize, Pos)>,
    queue: &mut Vec<(usize, Pos)>,
    budget: &mut usize,
) -> bool {
    for reference in tree.get_dependencies() {
        match reference {
            ReferenceType::Cell { sheet, row, col, .. } => {
                let Some(s) = resolve_sheet(book, home, sheet) else {
                    continue;
                };
                let pos = Pos::new(*row, *col);
                if (s, pos) == target {
                    return true;
                }
                if *budget > 0
                    && book.sheets.get(s).is_some_and(|data| data.formulas.contains(&pos))
                    && seen.insert((s, pos))
                {
                    *budget -= 1;
                    queue.push((s, pos));
                }
            }
            ReferenceType::Range { sheet, start_row, start_col, end_row, end_col, .. } => {
                let Some(s) = resolve_sheet(book, home, sheet) else {
                    continue;
                };
                let r0 = start_row.unwrap_or(1);
                let r1 = end_row.unwrap_or(MAX_ROWS);
                let c0 = start_col.unwrap_or(1);
                let c1 = end_col.unwrap_or(MAX_COLUMNS);
                let (r0, r1) = (r0.min(r1), r0.max(r1));
                let (c0, c1) = (c0.min(c1), c0.max(c1));
                if s == target.0
                    && (r0..=r1).contains(&target.1.row)
                    && (c0..=c1).contains(&target.1.column)
                {
                    return true;
                }
                if *budget == 0 {
                    continue;
                }
                let Some(data) = book.sheets.get(s) else {
                    continue;
                };
                for &pos in data.formulas.range(Pos::new(r0, 1)..=Pos::new(r1, MAX_COLUMNS)) {
                    if !(c0..=c1).contains(&pos.column) {
                        continue;
                    }
                    if *budget == 0 {
                        break;
                    }
                    if seen.insert((s, pos)) {
                        *budget -= 1;
                        queue.push((s, pos));
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn resolve_sheet(book: &Book, home: usize, name: &Option<String>) -> Option<usize> {
    match name {
        None => Some(home),
        Some(name) => book.sheet_index(name),
    }
}

/// 割り算の分母が 0 や空（あるいは数値以外）になる形を弾く。
fn has_bad_divisor(book: &Book, sheet: usize, at: Pos, tree: &ASTNode) -> bool {
    let mut bad = false;
    walk(tree, &mut |node| {
        if bad {
            return;
        }
        let ASTNodeType::BinaryOp { op: BinaryOperator::Divide, right, .. } = &node.node_type
        else {
            return;
        };
        let value = match &right.node_type {
            ASTNodeType::Literal(lit) => Value::from(lit.clone()),
            ASTNodeType::Reference {
                reference: ReferenceType::Cell { sheet: s, row, col, .. },
                ..
            } => resolve_sheet(book, sheet, s)
                .map_or(Value::Empty, |idx| book.value(idx, Pos::new(*row, *col))),
            _ => eval_ast(book, sheet, right, at),
        };
        if !matches!(value, Value::Number(n) if n.is_finite() && n != 0.0) {
            bad = true;
        }
    });
    bad
}

// ---- 関数の検索と並び替え ----

struct HelpEntry<'a> {
    name: &'static str,
    summary: &'a str,
    words: &'a str,
    purpose: &'a str,
}

fn normalize_query(typed: &str) -> String {
    let converted: String = typed
        .chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' => ' ',
            _ => c,
        })
        .collect();
    converted.trim().to_owned()
}

fn guessed_function_names(book: &Book, sheet: usize, at: Pos) -> Vec<String> {
    let mut names = Vec::new();
    for g in guess(book, sheet, at) {
        let Ok(tree) = parse(&g.formula) else {
            continue;
        };
        walk(&tree, &mut |node| {
            if let ASTNodeType::Function { name, .. } = &node.node_type {
                let upper = name.to_ascii_uppercase();
                let clean = upper.trim_start_matches("_XLFN.").to_owned();
                if !names.contains(&clean) {
                    names.push(clean);
                }
            }
        });
    }
    names
}

fn is_common_function(name: &str) -> bool {
    COMMON_FUNCTIONS.iter().any(|&known| known.eq_ignore_ascii_case(name))
}

fn search_functions(
    query: &str,
    guessed: &[String],
    entries: &[HelpEntry<'_>],
    limit: usize,
) -> Vec<&'static str> {
    if query.is_empty() || limit == 0 {
        return Vec::new();
    }
    let help_map: HashMap<&'static str, &HelpEntry<'_>> =
        entries.iter().map(|entry| (entry.name, entry)).collect();

    let mut seen: HashSet<&'static str> = HashSet::new();
    let mut candidates: Vec<&'static str> = Vec::new();
    for name in crate::functions::usable() {
        if seen.insert(name) {
            candidates.push(name);
        }
    }

    let tokens: Vec<&str> = query.split_whitespace().collect();
    let single_upper = (tokens.len() == 1).then(|| query.to_ascii_uppercase());
    let lower_tokens: Vec<String> = tokens.iter().map(|t| t.to_lowercase()).collect();

    let mut ranked: Vec<(u8, u8, usize, &'static str)> = Vec::new();
    for name in candidates {
        let entry = help_map.get(name).copied();
        let tier = if let Some(q_upper) = single_upper.as_deref() {
            match_single_token(name, entry, query, q_upper, &lower_tokens[0])
        } else {
            match_multi_tokens(name, entry, &lower_tokens)
        };
        let Some(tier) = tier else {
            continue;
        };
        let boost = if guessed.iter().any(|g| g.eq_ignore_ascii_case(name)) {
            0
        } else if is_common_function(name) {
            1
        } else {
            2
        };
        ranked.push((tier, boost, name.len(), name));
    }

    ranked.sort_unstable();
    ranked.truncate(limit);
    ranked.into_iter().map(|(_, _, _, name)| name).collect()
}

fn match_single_token(
    name: &'static str,
    entry: Option<&HelpEntry<'_>>,
    query: &str,
    q_upper: &str,
    q_lower: &str,
) -> Option<u8> {
    if name.eq_ignore_ascii_case(query) {
        return Some(0);
    }
    let name_upper = name.to_ascii_uppercase();
    if name_upper.starts_with(q_upper) {
        return Some(1);
    }
    if name_upper.contains(q_upper) {
        return Some(2);
    }
    let entry = entry?;
    if entry.words.split_whitespace().any(|w| w.to_lowercase() == q_lower)
        || entry.purpose.to_lowercase() == q_lower
    {
        return Some(3);
    }
    if entry.words.to_lowercase().contains(q_lower)
        || entry.purpose.to_lowercase().contains(q_lower)
    {
        return Some(4);
    }
    if entry.summary.to_lowercase().contains(q_lower) {
        return Some(5);
    }
    None
}

fn match_multi_tokens(
    name: &'static str,
    entry: Option<&HelpEntry<'_>>,
    lower_tokens: &[String],
) -> Option<u8> {
    let name_lower = name.to_ascii_lowercase();
    let words_lower = entry.map_or_else(String::new, |e| e.words.to_lowercase());
    let purpose_lower = entry.map_or_else(String::new, |e| e.purpose.to_lowercase());
    let summary_lower = entry.map_or_else(String::new, |e| e.summary.to_lowercase());

    let all_in_primary = lower_tokens.iter().all(|tok| {
        name_lower.contains(tok.as_str())
            || words_lower.contains(tok.as_str())
            || purpose_lower.contains(tok.as_str())
    });
    if all_in_primary {
        return Some(4);
    }
    let all_in_any = lower_tokens.iter().all(|tok| {
        name_lower.contains(tok.as_str())
            || words_lower.contains(tok.as_str())
            || purpose_lower.contains(tok.as_str())
            || summary_lower.contains(tok.as_str())
    });
    all_in_any.then_some(5)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::Cell;
    use crate::layout::Area;
    use crate::style::{Border, Color, StylePatch};
    use crate::value::Content;

    fn at(name: &str) -> Pos {
        Pos::parse(name).unwrap()
    }

    fn filled(cells: &[(&str, &str)]) -> Book {
        let mut book = Book::new();
        for (name, text) in cells {
            book.type_text(0, at(name), text).unwrap();
        }
        book
    }

    fn assert_first_guess(book: &Book, cell: &str, expected_formula: &str, expected_value: f64) {
        let rev_before = book.revision();
        let got = guess(book, 0, at(cell));
        assert_eq!(book.revision(), rev_before, "guess はブックを変更しない");
        assert!(!got.is_empty(), "{cell}: 候補 {expected_formula} を期待したが空だった");
        assert_eq!(got[0].formula, expected_formula, "{cell}: got={got:?}");
        match got[0].value {
            Value::Number(n) => {
                assert!(
                    (n - expected_value).abs() < 1e-9,
                    "{cell}: value={n}, expected={expected_value}"
                );
            }
            ref other => panic!("{cell}: 数値でない結果 {other:?}"),
        }
    }

    #[test]
    fn vertical_and_horizontal_sum() {
        let book = filled(&[
            ("A1", "品名"),
            ("B1", "1月"),
            ("C1", "2月"),
            ("D1", " 合　計 "),
            ("A2", "りんご"),
            ("B2", "100"),
            ("C2", "200"),
            ("A3", "みかん"),
            ("B3", "150"),
            ("C3", "250"),
            ("A4", "合計"),
        ]);
        // 縦の合計。
        assert_first_guess(&book, "B4", "=SUM(B2:B3)", 250.0);
        // 横の合計（全角空白を含む見出しも吸収）。
        assert_first_guess(&book, "D2", "=SUM(B2:C2)", 300.0);
    }

    #[test]
    fn average_count_max_min() {
        let book = filled(&[
            ("A1", "品名"),
            ("B1", "売上"),
            ("A2", "りんご"),
            ("B2", "100"),
            ("A3", "みかん"),
            ("B3", "200"),
            ("A4", "バナナ"),
            ("B4", "300"),
            ("A5", "合計"),
            ("B5", "=SUM(B2:B4)"),
            ("A6", "平均"),
            ("A7", "件数"),
            ("A8", "最大"),
            ("A9", "最小"),
        ]);
        // 合計行のすぐ下に並んでも、合計行を巻き込まずデータ範囲だけを使う。
        assert_first_guess(&book, "B6", "=AVERAGE(B2:B4)", 200.0);

        let mut book2 = book;
        book2.type_text(0, at("B6"), "=AVERAGE(B2:B4)").unwrap();
        assert_first_guess(&book2, "B7", "=COUNT(B2:B4)", 3.0);
        book2.type_text(0, at("B7"), "=COUNT(B2:B4)").unwrap();
        assert_first_guess(&book2, "B8", "=MAX(B2:B4)", 300.0);
        book2.type_text(0, at("B8"), "=MAX(B2:B4)").unwrap();
        assert_first_guess(&book2, "B9", "=MIN(B2:B4)", 100.0);
    }

    #[test]
    fn ratio_with_and_without_total_and_zero_guard() {
        let book = filled(&[
            ("A1", "店舗"),
            ("B1", "売上"),
            ("C1", "構成比"),
            ("A2", "東京"),
            ("B2", "100"),
            ("A3", "大阪"),
            ("B3", "300"),
            ("A4", "合計"),
            ("B4", "=SUM(B2:B3)"),
        ]);
        assert_first_guess(&book, "C2", "=B2/$B$4", 0.25);

        // 合計行がまだないときは列の SUM で割る。
        let no_total = filled(&[
            ("A1", "店舗"),
            ("B1", "売上"),
            ("C1", "割合"),
            ("A2", "東京"),
            ("B2", "100"),
            ("A3", "大阪"),
            ("B3", "300"),
        ]);
        assert_first_guess(&no_total, "C2", "=B2/SUM($B$2:$B$3)", 0.25);

        // 分母が 0 のときは出さない。
        let zero = filled(&[
            ("A1", "店舗"),
            ("B1", "売上"),
            ("C1", "割合"),
            ("A2", "東京"),
            ("B2", "0"),
            ("A3", "大阪"),
            ("B3", "0"),
            ("A4", "合計"),
            ("B4", "=SUM(B2:B3)"),
        ]);
        assert!(guess(&zero, 0, at("C2")).is_empty());
    }

    #[test]
    fn year_over_year_and_month_over_month() {
        let book = filled(&[
            ("A1", "部門"),
            ("B1", "前年"),
            ("C1", "今年"),
            ("D1", "前年比"),
            ("A2", "営業"),
            ("B2", "100"),
            ("C2", "120"),
            ("A3", "新規"),
            ("B3", "0"),
            ("C3", "50"),
        ]);
        assert_first_guess(&book, "D2", "=C2/B2", 1.2);
        // 分母が 0 の行では出さない。
        assert!(guess(&book, 0, at("D3")).is_empty());

        // 縦に月が並ぶ前月比。
        let monthly = filled(&[
            ("A1", "月"),
            ("B1", "売上"),
            ("C1", "前月比"),
            ("A2", "1月"),
            ("B2", "200"),
            ("A3", "2月"),
            ("B3", "250"),
        ]);
        assert_first_guess(&monthly, "C3", "=B3/B2", 1.25);
        assert!(guess(&monthly, 0, at("C2")).is_empty());
    }

    #[test]
    fn consumption_tax_ten_and_eight_percent() {
        let book = filled(&[
            ("A1", "品名"),
            ("B1", "金額"),
            ("C1", "消費税"),
            ("D1", "消費税（８％）"),
            ("E1", "税込"),
            ("A2", "弁当"),
            ("B2", "1000"),
        ]);
        assert_first_guess(&book, "C2", "=B2*0.1", 100.0);

        let book8 = filled(&[
            ("A1", "品名"),
            ("B1", "金額"),
            ("C1", "消費税（８％）"),
            ("A2", "弁当"),
            ("B2", "1000"),
        ]);
        assert_first_guess(&book8, "C2", "=B2*0.08", 80.0);

        // 金額・消費税・税込が並ぶと「金額+消費税」を提案する。
        let gross = filled(&[
            ("A1", "品名"),
            ("B1", "金額"),
            ("C1", "消費税"),
            ("D1", "税込"),
            ("A2", "本"),
            ("B2", "1000"),
            ("C2", "=B2*0.1"),
        ]);
        assert_first_guess(&gross, "D2", "=B2+C2", 1100.0);

        // 税抜は 1.1 で割り、縦型の請求書（小計→消費税→合計）も扱う。
        let net =
            filled(&[("A1", "品名"), ("B1", "税込"), ("C1", "税抜"), ("A2", "本"), ("B2", "1100")]);
        assert_first_guess(&net, "C2", "=B2/1.1", 1000.0);

        let mut invoice = filled(&[
            ("A1", "品名"),
            ("B1", "金額"),
            ("A2", "作業A"),
            ("B2", "1000"),
            ("A3", "作業B"),
            ("B3", "2000"),
            ("A4", "小計"),
            ("B4", "=SUM(B2:B3)"),
            ("A5", "消費税"),
            ("A6", "合計"),
        ]);
        assert_first_guess(&invoice, "B5", "=B4*0.1", 300.0);
        invoice.type_text(0, at("B5"), "=B4*0.1").unwrap();
        assert_first_guess(&invoice, "B6", "=SUM(B4:B5)", 3300.0);
    }

    #[test]
    fn neighbor_formula_pattern() {
        let book = filled(&[
            ("A1", "品名"),
            ("B1", "単価"),
            ("C1", "数量"),
            ("D1", "小計"),
            ("A2", "りんご"),
            ("B2", "100"),
            ("C2", "3"),
            ("D2", "=B2*C2"),
            ("A3", "みかん"),
            ("B3", "80"),
            ("C3", "5"),
        ]);
        assert_first_guess(&book, "D3", "=B3*C3", 400.0);

        // 左の合計を右の列へ写す。
        let right = filled(&[
            ("A1", "品名"),
            ("B1", "1月"),
            ("C1", "2月"),
            ("A2", "りんご"),
            ("B2", "10"),
            ("C2", "20"),
            ("A3", "みかん"),
            ("B3", "30"),
            ("C3", "40"),
            ("A4", "合計"),
            ("B4", "=SUM(B2:B3)"),
        ]);
        assert_first_guess(&right, "C4", "=SUM(C2:C3)", 60.0);

        // 合計行のすぐ下の空行へ SUM を下向きに写さない。
        assert!(guess(&right, 0, at("B5")).is_empty());
    }

    #[test]
    fn table_with_subtotals_does_not_double_count() {
        let mut book = filled(&[
            ("A1", "項目"),
            ("B1", "金額"),
            ("A2", "関東A"),
            ("B2", "100"),
            ("A3", "関東B"),
            ("B3", "200"),
            ("A4", "小計"),
            ("B4", "=SUM(B2:B3)"),
            ("A5", "関西A"),
            ("B5", "300"),
            ("A6", "関西B"),
            ("B6", "400"),
            ("A7", "小計"),
            ("A8", "合計"),
        ]);
        // 2つ目の小計は直前の小計より下だけを足す。
        assert_first_guess(&book, "B7", "=SUM(B5:B6)", 700.0);

        // 小計を埋めた後の合計は小計どうしだけを足して二重に数えない。
        book.type_text(0, at("B7"), "=SUM(B5:B6)").unwrap();
        assert_first_guess(&book, "B8", "=SUM(B4,B7)", 1000.0);

        // SUBTOTAL(9, ...) でも二重に数えない。
        let sub = filled(&[
            ("A1", "項目"),
            ("B1", "金額"),
            ("A2", "A"),
            ("B2", "100"),
            ("A3", "B"),
            ("B3", "200"),
            ("A4", "小計"),
            ("B4", "=SUBTOTAL(9,B2:B3)"),
            ("A5", "C"),
            ("B5", "300"),
            ("A6", "D"),
            ("B6", "400"),
            ("A7", "小計"),
            ("B7", "=SUBTOTAL(9,B5:B6)"),
            ("A8", "総計"),
        ]);
        assert_first_guess(&sub, "B8", "=SUM(B4,B7)", 1000.0);
    }

    #[test]
    fn year_header_is_excluded_from_range() {
        let book = filled(&[
            ("A1", "部門"),
            ("B1", "2024"),
            ("C1", "2025"),
            ("A2", "東京"),
            ("B2", "100"),
            ("C2", "120"),
            ("A3", "大阪"),
            ("B3", "200"),
            ("C3", "250"),
            ("A4", "合計"),
        ]);
        assert_first_guess(&book, "B4", "=SUM(B2:B3)", 300.0);
        assert_first_guess(&book, "C4", "=SUM(C2:C3)", 370.0);

        // 1列だけでも年 2024 を入れない。
        let single = filled(&[("B1", "2024"), ("B2", "100"), ("B3", "200"), ("A4", "合計")]);
        assert_first_guess(&single, "B4", "=SUM(B2:B3)", 300.0);

        // 横の合計でも、左端の「年」列（2024）を入れない。
        let horizontal = filled(&[
            ("A1", "年"),
            ("B1", "1月"),
            ("C1", "2月"),
            ("D1", "合計"),
            ("A2", "2024"),
            ("B2", "100"),
            ("C2", "200"),
            ("A3", "2025"),
            ("B3", "150"),
            ("C3", "250"),
        ]);
        assert_first_guess(&horizontal, "D2", "=SUM(B2:C2)", 300.0);
    }

    #[test]
    fn amount_diff_and_balance() {
        let amount = filled(&[
            ("A1", "品名"),
            ("B1", "単価"),
            ("C1", "数量"),
            ("D1", "金額"),
            ("A2", "鉛筆"),
            ("B2", "120"),
            ("C2", "4"),
        ]);
        assert_first_guess(&amount, "D2", "=B2*C2", 480.0);

        let profit = filled(&[
            ("A1", "商品"),
            ("B1", "売上"),
            ("C1", "原価"),
            ("D1", "粗利"),
            ("A2", "A"),
            ("B2", "500"),
            ("C2", "320"),
        ]);
        assert_first_guess(&profit, "D2", "=B2-C2", 180.0);

        let ledger = filled(&[
            ("A1", "内容"),
            ("B1", "入金"),
            ("C1", "出金"),
            ("D1", "残高"),
            ("A2", "繰越"),
            ("B2", "1000"),
            ("C2", "200"),
            ("D2", "800"),
            ("A3", "買物"),
            ("B3", "0"),
            ("C3", "150"),
        ]);
        assert_first_guess(&ledger, "D3", "=D2+B3-C3", 650.0);
    }

    #[test]
    fn both_directions_when_ambiguous_and_empty_without_heading() {
        // 見出しがなければ数値が並んでいても何も出さない。
        let plain = filled(&[
            ("A1", "品名"),
            ("B1", "売上"),
            ("A2", "りんご"),
            ("B2", "100"),
            ("A3", "みかん"),
            ("B3", "200"),
        ]);
        assert!(guess(&plain, 0, at("B4")).is_empty());

        // 縦横の両方が「合計」なら両方とも候補に出る。
        let cross = filled(&[
            ("A1", "品名"),
            ("B1", "1月"),
            ("C1", "2月"),
            ("D1", "合計"),
            ("A2", "りんご"),
            ("B2", "10"),
            ("C2", "20"),
            ("D2", "=SUM(B2:C2)"),
            ("A3", "みかん"),
            ("B3", "30"),
            ("C3", "40"),
            ("D3", "=SUM(B3:C3)"),
            ("A4", "合計"),
            ("B4", "=SUM(B2:B3)"),
            ("C4", "=SUM(C2:C3)"),
        ]);
        let got = guess(&cross, 0, at("D4"));
        let formulas: Vec<&str> = got.iter().map(|g| g.formula.as_str()).collect();
        assert!(formulas.contains(&"=SUM(D2:D3)"), "got={got:?}");
        assert!(formulas.contains(&"=SUM(B4:C4)"), "got={got:?}");
    }

    #[test]
    fn merges_borders_and_circular_guards() {
        // 結合セルの見出しを読む。
        let mut merged = filled(&[
            ("A1", "品名"),
            ("B1", "売上"),
            ("A2", "りんご"),
            ("B2", "100"),
            ("A3", "みかん"),
            ("B3", "200"),
            ("A4", "合計"),
        ]);
        merged.merge_cells(0, Area::parse("A4:B4").unwrap()).unwrap();
        // C 列に数値と合計があるとき、結合された A4:B4 の「合計」を拾う。
        merged.type_text(0, at("C2"), "50").unwrap();
        merged.type_text(0, at("C3"), "70").unwrap();
        assert_first_guess(&merged, "C4", "=SUM(C2:C3)", 120.0);

        // 太い罫線で分かれた2つの表をまたがない。
        let mut bordered =
            filled(&[("B1", "10"), ("B2", "20"), ("B3", "30"), ("B4", "40"), ("A5", "合計")]);
        bordered
            .apply_style(
                0,
                Area::parse("B2:B2").unwrap(),
                &StylePatch {
                    border_bottom: Some(Border::new(BorderKind::Medium, Some(Color::BLACK))),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_first_guess(&bordered, "B5", "=SUM(B3:B4)", 70.0);

        // 間接的な循環参照（B2 が C2 を参照しているときに C2 で B2*0.1）を出さない。
        let circular = filled(&[("B1", "金額"), ("C1", "消費税"), ("B2", "=C2+100")]);
        assert!(guess(&circular, 0, at("C2")).is_empty());

        // 日付列には合計を出さない。
        let mut dates = Book::new();
        dates.set_column_kind(0, 2, ColumnKind::Date).unwrap();
        dates.type_text(0, at("B1"), "日付").unwrap();
        dates.type_text(0, at("B2"), "2026/1/1").unwrap();
        dates.type_text(0, at("B3"), "2026/1/2").unwrap();
        dates.type_text(0, at("A4"), "合計").unwrap();
        assert!(guess(&dates, 0, at("B4")).is_empty());
    }

    #[test]
    fn empty_sheet_edge_cells_and_large_column() {
        let empty = Book::new();
        for pos in [
            Pos::new(1, 1),
            Pos::new(1, MAX_COLUMNS),
            Pos::new(MAX_ROWS, 1),
            Pos::new(MAX_ROWS, MAX_COLUMNS),
            Pos::new(0, 0),
            Pos::new(MAX_ROWS + 1, 1),
        ] {
            assert!(guess(&empty, 0, pos).is_empty(), "{pos:?}");
        }
        assert!(guess(&empty, 99, Pos::new(2, 2)).is_empty());

        // 100,000 行の列では上限を超えるため途中の範囲を出さず、速く返る。
        let mut huge = Book::new();
        let mut cells: Vec<(Pos, Cell)> =
            (1..=100_000u32).map(|r| (Pos::new(r, 2), Cell::from(Content::Number(1.0)))).collect();
        cells.push((Pos::new(100_001, 1), Cell::from(Content::Text("合計".into()))));
        huge.set_cells(0, "準備", cells).unwrap();
        assert!(guess(&huge, 0, Pos::new(100_001, 2)).is_empty());
    }

    #[test]
    fn functions_ranking_and_japanese_search() {
        let book = filled(&[
            ("A1", "品名"),
            ("B1", "売上"),
            ("A2", "りんご"),
            ("B2", "100"),
            ("A3", "みかん"),
            ("B3", "200"),
            ("A4", "合計"),
        ]);
        // 空文字は空。
        assert!(functions(&book, 0, at("B4"), "", 10).is_empty());
        assert!(functions(&book, 0, at("B4"), "   ", 10).is_empty());

        // 完全一致は1番上。
        let exact = functions(&book, 0, at("B4"), "sum", 10);
        assert_eq!(exact.first().copied(), Some("SUM"));
        // 前方一致が途中一致より先。
        let sum_pos = exact.iter().position(|&n| n == "SUM").unwrap();
        let sumif_pos = exact.iter().position(|&n| n == "SUMIF").unwrap();
        assert!(sum_pos < sumif_pos);
        if let Some(dsum_pos) = exact.iter().position(|&n| n == "DSUM") {
            assert!(sumif_pos < dsum_pos);
        }

        // guess が使った関数（B4 では SUM）が前方一致の中で最上位に来る。
        let s_list = functions(&book, 0, at("B4"), "s", 10);
        assert_eq!(s_list.first().copied(), Some("SUM"));

        // help の説明を使った日本語検索（LIST が空でも単体で検証できる）。
        let sample_help = [
            HelpEntry {
                name: "SUM",
                summary: "数値の合計を求める",
                words: "合計 たし算 総計",
                purpose: "集計",
            },
            HelpEntry {
                name: "SUMIF",
                summary: "条件に合う数値だけを合計する",
                words: "合計 条件",
                purpose: "集計",
            },
            HelpEntry {
                name: "IF",
                summary: "条件によって返す値を分ける",
                words: "条件 分岐 もし",
                purpose: "条件",
            },
            HelpEntry {
                name: "AVERAGE",
                summary: "数値の平均を求める",
                words: "平均",
                purpose: "統計",
            },
        ];
        let ja_sum = search_functions("合計", &[], &sample_help, 10);
        assert_eq!(ja_sum.first().copied(), Some("SUM"));
        assert!(ja_sum.contains(&"SUMIF"));

        let ja_if = search_functions("条件", &[], &sample_help, 10);
        assert_eq!(ja_if.first().copied(), Some("IF"));
        assert!(ja_if.contains(&"SUMIF"));

        // 複数語での日本語検索。
        let ja_both = search_functions("条件 合計", &[], &sample_help, 10);
        assert_eq!(ja_both.first().copied(), Some("SUMIF"));

        // help::LIST が埋まっている環境では公開の functions でも直接確かめる。
        if crate::help::all().next().is_some() {
            assert!(functions(&book, 0, at("B4"), "合計", 10).contains(&"SUM"));
            assert!(functions(&book, 0, at("B4"), "条件", 10).contains(&"IF"));
        }
    }
}
