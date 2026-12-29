//! 条件付き書式。

use std::borrow::Cow;
use std::collections::HashMap;

use formualizer::common::LiteralValue;
use formualizer::eval::interpreter::Interpreter;
use formualizer::eval::reference::{CellRef, Coord};

use crate::address::{Axis, MAX_COLUMNS, MAX_ROWS, Pos};
use crate::book::Book;
use crate::format;
use crate::layout::Area;
use crate::refs::{self, Line, Shape};
use crate::value::{Content, ErrorKind, Value};

/// RGB の色。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn from_rgb(hex: u32) -> Self {
        Self { r: ((hex >> 16) & 0xFF) as u8, g: ((hex >> 8) & 0xFF) as u8, b: (hex & 0xFF) as u8 }
    }

    fn lerp(self, other: Self, t: f64) -> Self {
        let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
        let mix = |a: u8, b: u8| {
            (f64::from(a) + (f64::from(b) - f64::from(a)) * t).round().clamp(0.0, 255.0) as u8
        };
        Self::new(mix(self.r, other.r), mix(self.g, other.g), mix(self.b, other.b))
    }
}

/// 数値や日付の比較方法（8種類）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compare {
    GreaterThan,
    GreaterOrEqual,
    LessThan,
    LessOrEqual,
    Equal,
    NotEqual,
    Between,
    NotBetween,
}

impl Compare {
    /// 有限な数値どうしを比較する。NaN や無限大が含まれるときは `false`。
    pub fn matches(self, value: f64, first: f64, second: Option<f64>) -> bool {
        if !value.is_finite() || !first.is_finite() {
            return false;
        }
        match self {
            Compare::GreaterThan => value > first,
            Compare::GreaterOrEqual => value >= first,
            Compare::LessThan => value < first,
            Compare::LessOrEqual => value <= first,
            Compare::Equal => value == first,
            Compare::NotEqual => value != first,
            Compare::Between | Compare::NotBetween => {
                let Some(second) = second.filter(|v| v.is_finite()) else { return false };
                let (low, high) = (first.min(second), first.max(second));
                let inside = value >= low && value <= high;
                if self == Compare::Between { inside } else { !inside }
            }
        }
    }

    /// 整数や文字数など、順序のある値を正確に比較する。
    pub(crate) fn matches_ord<T: Ord + Copy>(self, value: T, first: T, second: Option<T>) -> bool {
        match self {
            Compare::GreaterThan => value > first,
            Compare::GreaterOrEqual => value >= first,
            Compare::LessThan => value < first,
            Compare::LessOrEqual => value <= first,
            Compare::Equal => value == first,
            Compare::NotEqual => value != first,
            Compare::Between | Compare::NotBetween => {
                let Some(second) = second else { return false };
                let (low, high) = (first.min(second), first.max(second));
                let inside = value >= low && value <= high;
                if self == Compare::Between { inside } else { !inside }
            }
        }
    }
}

/// 文字の条件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextMatch {
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
}

/// 上位・下位の条件。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rank {
    /// `true` なら上位、`false` なら下位。
    pub top: bool,
    /// `true` なら割合（%）、`false` なら個数。
    pub percent: bool,
    pub count: f64,
}

/// 平均との比較。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Average {
    Above,
    Below,
    AboveOrEqual,
    BelowOrEqual,
}

/// カラースケールとデータバーの境界の決め方。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Threshold {
    /// データバーだけで使う。0 か最小値（最大値）のうち、0 を含む側にする。
    Auto,
    Min,
    Max,
    Number(f64),
    Percent(f64),
    Percentile(f64),
}

/// カラースケールの1つの基準点。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorStop {
    pub threshold: Threshold,
    pub color: Color,
}

/// 2色または3色のカラースケール。
#[derive(Clone, Debug, PartialEq)]
pub struct ColorScale {
    pub min: ColorStop,
    pub mid: Option<ColorStop>,
    pub max: ColorStop,
}

/// データバーの設定。
#[derive(Clone, Debug, PartialEq)]
pub struct DataBar {
    pub min: Threshold,
    pub max: Threshold,
    pub color: Color,
    pub negative_color: Option<Color>,
}

/// 条件を満たしたときに当てる見た目。`None` の項目は変えない。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Format {
    pub text: Option<Color>,
    pub fill: Option<Color>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
}

/// 書式を当てるかどうかの条件。
#[derive(Clone, Debug, PartialEq)]
pub enum Condition {
    Compare {
        op: Compare,
        first: f64,
        second: Option<f64>,
    },
    Text {
        op: TextMatch,
        query: String,
    },
    Blank,
    NotBlank,
    Error,
    NotError,
    Duplicate,
    Unique,
    Rank(Rank),
    Average(Average),
    /// 規則の左上のセルを基準に相対参照をずらして評価する数式。
    Formula(String),
}

/// 条件付き書式の規則の中身。
#[derive(Clone, Debug, PartialEq)]
pub enum RuleKind {
    Format { condition: Condition, format: Format },
    ColorScale(ColorScale),
    DataBar(DataBar),
}

/// 1つの条件付き書式の規則。
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub areas: Vec<Area>,
    /// 優先順。小さいほど優先度が高い（Excel と同じ）。
    pub priority: u32,
    /// 条件を満たしたら、これより優先度の低い規則を評価しない。
    pub stop_if_true: bool,
    pub kind: RuleKind,
}

/// データバーの描画位置（セルの幅を 0〜1 とした割合）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    /// バーの左端（0〜1）。
    pub start: f64,
    /// バーの長さ（0〜1）。
    pub length: f64,
    /// 0 の基準軸の位置（0〜1）。
    pub axis: f64,
    pub negative: bool,
    pub color: Color,
}

/// セルに適用する条件付き書式の結果。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resolved {
    pub text: Option<Color>,
    pub fill: Option<Color>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    /// カラースケールによる色。通常の塗りと同じく、優先度の高い方だけが入る。
    pub scale: Option<Color>,
    pub bar: Option<Bar>,
}

impl Resolved {
    pub fn is_empty(&self) -> bool {
        self.text.is_none()
            && self.fill.is_none()
            && self.bold.is_none()
            && self.italic.is_none()
            && self.underline.is_none()
            && self.strike.is_none()
            && self.scale.is_none()
            && self.bar.is_none()
    }

    /// 通常の塗りとカラースケールを合わせた背景色。
    pub fn background(&self) -> Option<Color> {
        self.fill.or(self.scale)
    }
}

/// 範囲の集計結果を1度だけ作り、セルごとの問い合わせを使い回す評価器。
#[derive(Clone, Debug)]
pub struct Evaluator {
    rules: Vec<CompiledRule>,
}

#[derive(Clone, Debug)]
struct CompiledRule {
    areas: Vec<Area>,
    bounds: Area,
    origin: Pos,
    stop_if_true: bool,
    kind: CompiledKind,
}

#[derive(Clone, Debug)]
enum CompiledKind {
    Compare { op: Compare, first: f64, second: Option<f64>, format: Format },
    Text { op: TextMatch, query_lower: String, format: Format },
    Blank(Format),
    NotBlank(Format),
    Error(Format),
    NotError(Format),
    Duplicate { counts: HashMap<CellKey, u32>, want_duplicate: bool, format: Format },
    Rank { top: bool, threshold: Option<f64>, format: Format },
    Average { kind: Average, mean: Option<f64>, format: Format },
    Formula { text: String, format: Format },
    ColorScale(ResolvedScale),
    DataBar(ResolvedBar),
}

#[derive(Clone, Copy, Debug)]
struct ResolvedScale {
    min_value: f64,
    min_color: Color,
    mid: Option<(f64, Color)>,
    max_value: f64,
    max_color: Color,
    valid: bool,
}

#[derive(Clone, Copy, Debug)]
struct ResolvedBar {
    low: f64,
    high: f64,
    color: Color,
    negative_color: Color,
    valid: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum CellKey {
    Number(u64),
    Text(String),
    Bool(bool),
    Error(ErrorKind),
}

impl CellKey {
    fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Empty => None,
            Value::Number(number) if number.is_finite() => {
                let normalized = if *number == 0.0 { 0.0 } else { *number };
                Some(Self::Number(normalized.to_bits()))
            }
            Value::Number(_) => None,
            Value::Text(text) if text.is_empty() => None,
            Value::Text(text) => Some(Self::Text(text.to_lowercase())),
            Value::Bool(on) => Some(Self::Bool(*on)),
            Value::Error(kind) => Some(Self::Error(*kind)),
        }
    }
}

struct StatsCollector {
    numbers: Vec<f64>,
    counts: HashMap<CellKey, u32>,
    want_numbers: bool,
    want_counts: bool,
}

impl Evaluator {
    /// 規則を優先順に並べ、範囲の集計を1度だけ計算する。
    pub fn new(book: &Book, sheet: usize, rules: &[Rule]) -> Self {
        let mut order: Vec<usize> = (0..rules.len()).collect();
        order.sort_by_key(|index| rules[*index].priority);

        let mut prepared = Vec::with_capacity(order.len());
        let mut collectors: Vec<Option<StatsCollector>> = Vec::with_capacity(order.len());
        let mut need_scan = false;

        for index in order {
            let rule = &rules[index];
            let areas: Vec<Area> = rule.areas.iter().copied().filter_map(normalize_area).collect();
            let Some((bounds, origin)) = areas_bounds_and_origin(&areas) else {
                continue;
            };
            let collector = make_collector(&rule.kind);
            need_scan |= collector.is_some();
            prepared.push((rule, areas, bounds, origin));
            collectors.push(collector);
        }

        if need_scan {
            book.visit_rows(sheet, |row, used| {
                for cell in used {
                    let pos = Pos::new(row, cell.column);
                    let value = cell
                        .result
                        .as_ref()
                        .map_or_else(|| content_value(&cell.cell.content), Cow::Borrowed);
                    for (slot, (_, areas, bounds, _)) in collectors.iter_mut().zip(prepared.iter())
                    {
                        let Some(collector) = slot else { continue };
                        if !bounds.contains(pos) || !areas.iter().any(|area| area.contains(pos)) {
                            continue;
                        }
                        if collector.want_numbers
                            && let Value::Number(number) = *value
                            && number.is_finite()
                        {
                            collector.numbers.push(number);
                        }
                        if collector.want_counts
                            && let Some(key) = CellKey::from_value(&value)
                        {
                            *collector.counts.entry(key).or_insert(0) += 1;
                        }
                    }
                }
                true
            });
        }

        let compiled = prepared
            .into_iter()
            .zip(collectors)
            .map(|((rule, areas, bounds, origin), collector)| CompiledRule {
                areas,
                bounds,
                origin,
                stop_if_true: rule.stop_if_true,
                kind: compile_kind(&rule.kind, collector),
            })
            .collect();

        Self { rules: compiled }
    }

    /// 1つのセルに適用される見た目を返す。数式条件は `book` の値で評価する。
    pub fn evaluate(&self, book: &Book, sheet: usize, at: Pos) -> Option<Resolved> {
        if !at.is_valid() {
            return None;
        }
        let mut resolved = Resolved::default();
        let mut cached_value: Option<Value> = None;

        for rule in &self.rules {
            if !rule.bounds.contains(at) || !rule.areas.iter().any(|area| area.contains(at)) {
                continue;
            }
            let value = cached_value.get_or_insert_with(|| book.value(sheet, at));
            match &rule.kind {
                CompiledKind::ColorScale(scale) => {
                    if resolved.fill.is_none()
                        && resolved.scale.is_none()
                        && let Value::Number(number) = *value
                        && let Some(color) = scale.color_for(number)
                    {
                        resolved.scale = Some(color);
                    }
                }
                CompiledKind::DataBar(bar) => {
                    if resolved.bar.is_none()
                        && let Value::Number(number) = *value
                        && let Some(drawn) = bar.bar_for(number)
                    {
                        resolved.bar = Some(drawn);
                    }
                }
                _ => {
                    let (matched, format) =
                        match_rule(&rule.kind, rule.origin, book, sheet, at, value);
                    if matched {
                        apply_format(&mut resolved, format);
                        if rule.stop_if_true {
                            break;
                        }
                    }
                }
            }
        }
        (!resolved.is_empty()).then_some(resolved)
    }
}

fn make_collector(kind: &RuleKind) -> Option<StatsCollector> {
    let (want_numbers, want_counts) = match kind {
        RuleKind::Format { condition: Condition::Duplicate | Condition::Unique, .. } => {
            (false, true)
        }
        RuleKind::Format { condition: Condition::Rank(_) | Condition::Average(_), .. }
        | RuleKind::ColorScale(_)
        | RuleKind::DataBar(_) => (true, false),
        RuleKind::Format { .. } => return None,
    };
    Some(StatsCollector { numbers: Vec::new(), counts: HashMap::new(), want_numbers, want_counts })
}

fn compile_kind(kind: &RuleKind, collector: Option<StatsCollector>) -> CompiledKind {
    let mut numbers = collector.as_ref().map_or_else(Vec::new, |c| c.numbers.clone());
    match kind {
        RuleKind::Format { condition, format } => {
            let format = format.clone();
            match condition {
                Condition::Compare { op, first, second } => {
                    CompiledKind::Compare { op: *op, first: *first, second: *second, format }
                }
                Condition::Text { op, query } => {
                    CompiledKind::Text { op: *op, query_lower: query.to_lowercase(), format }
                }
                Condition::Blank => CompiledKind::Blank(format),
                Condition::NotBlank => CompiledKind::NotBlank(format),
                Condition::Error => CompiledKind::Error(format),
                Condition::NotError => CompiledKind::NotError(format),
                Condition::Duplicate | Condition::Unique => CompiledKind::Duplicate {
                    counts: collector.map_or_else(HashMap::new, |c| c.counts),
                    want_duplicate: matches!(condition, Condition::Duplicate),
                    format,
                },
                Condition::Rank(rank) => CompiledKind::Rank {
                    top: rank.top,
                    threshold: rank_threshold(&mut numbers, *rank),
                    format,
                },
                Condition::Average(avg) => {
                    CompiledKind::Average { kind: *avg, mean: mean_of(&numbers), format }
                }
                Condition::Formula(text) => {
                    CompiledKind::Formula { text: ensure_equals(text), format }
                }
            }
        }
        RuleKind::ColorScale(scale) => {
            sort_f64(&mut numbers);
            CompiledKind::ColorScale(resolve_scale(scale, &numbers))
        }
        RuleKind::DataBar(bar) => {
            sort_f64(&mut numbers);
            CompiledKind::DataBar(resolve_bar(bar, &numbers))
        }
    }
}

fn match_rule<'a>(
    kind: &'a CompiledKind,
    origin: Pos,
    book: &Book,
    sheet: usize,
    at: Pos,
    value: &Value,
) -> (bool, &'a Format) {
    match kind {
        CompiledKind::Compare { op, first, second, format } => {
            let matched = match *value {
                Value::Number(number) => op.matches(number, *first, *second),
                _ => false,
            };
            (matched, format)
        }
        CompiledKind::Text { op, query_lower, format } => {
            let matched = value_as_text(value).is_some_and(|text| {
                let lower = text.to_lowercase();
                match op {
                    TextMatch::Contains => lower.contains(query_lower.as_str()),
                    TextMatch::NotContains => !lower.contains(query_lower.as_str()),
                    TextMatch::StartsWith => lower.starts_with(query_lower.as_str()),
                    TextMatch::EndsWith => lower.ends_with(query_lower.as_str()),
                }
            });
            (matched, format)
        }
        CompiledKind::Blank(format) => (is_blank(value), format),
        CompiledKind::NotBlank(format) => (!is_blank(value), format),
        CompiledKind::Error(format) => (matches!(value, Value::Error(_)), format),
        CompiledKind::NotError(format) => (!matches!(value, Value::Error(_)), format),
        CompiledKind::Duplicate { counts, want_duplicate, format } => {
            let matched = CellKey::from_value(value).is_some_and(|key| {
                let count = counts.get(&key).copied().unwrap_or(0);
                if *want_duplicate { count >= 2 } else { count == 1 }
            });
            (matched, format)
        }
        CompiledKind::Rank { top, threshold, format } => {
            let matched = match (value, *threshold) {
                (Value::Number(number), Some(limit)) if number.is_finite() => {
                    if *top {
                        *number >= limit
                    } else {
                        *number <= limit
                    }
                }
                _ => false,
            };
            (matched, format)
        }
        CompiledKind::Average { kind, mean, format } => {
            let matched = match (value, *mean) {
                (Value::Number(number), Some(mean)) if number.is_finite() => match kind {
                    Average::Above => *number > mean,
                    Average::Below => *number < mean,
                    Average::AboveOrEqual => *number >= mean,
                    Average::BelowOrEqual => *number <= mean,
                },
                _ => false,
            };
            (matched, format)
        }
        CompiledKind::Formula { text, format } => {
            let translated = refs::translate(text, origin, at);
            let result = eval_formula(book, sheet, &translated, at);
            (is_truthy(&result), format)
        }
        CompiledKind::ColorScale(_) | CompiledKind::DataBar(_) => {
            unreachable!("カラースケールとデータバーは呼び出し側で処理する")
        }
    }
}

fn apply_format(target: &mut Resolved, format: &Format) {
    if target.text.is_none() {
        target.text = format.text;
    }
    if target.fill.is_none() && target.scale.is_none() {
        target.fill = format.fill;
    }
    if target.bold.is_none() {
        target.bold = format.bold;
    }
    if target.italic.is_none() {
        target.italic = format.italic;
    }
    if target.underline.is_none() {
        target.underline = format.underline;
    }
    if target.strike.is_none() {
        target.strike = format.strike;
    }
}

fn sort_f64(values: &mut [f64]) {
    values.sort_by(f64::total_cmp);
}

fn rank_threshold(numbers: &mut [f64], rank: Rank) -> Option<f64> {
    if numbers.is_empty() || !rank.count.is_finite() || rank.count <= 0.0 {
        return None;
    }
    sort_f64(numbers);
    let total = numbers.len();
    let keep = if rank.percent {
        let count = ((total as f64) * (rank.count / 100.0)).floor() as usize;
        count.clamp(1, total)
    } else if rank.count >= total as f64 {
        total
    } else {
        (rank.count.floor() as usize).clamp(0, total)
    };
    if keep == 0 {
        return None;
    }
    Some(if rank.top { numbers[total - keep] } else { numbers[keep - 1] })
}

fn mean_of(numbers: &[f64]) -> Option<f64> {
    if numbers.is_empty() {
        return None;
    }
    let sum: f64 = numbers.iter().sum();
    let mean = sum / numbers.len() as f64;
    mean.is_finite().then_some(mean)
}

fn resolve_threshold(threshold: Threshold, sorted: &[f64]) -> Option<f64> {
    match threshold {
        Threshold::Auto => None,
        Threshold::Min => sorted.first().copied(),
        Threshold::Max => sorted.last().copied(),
        Threshold::Number(value) => value.is_finite().then_some(value),
        Threshold::Percent(percent) => {
            if !percent.is_finite() {
                return None;
            }
            let min = *sorted.first()?;
            let max = *sorted.last()?;
            let ratio = percent.clamp(0.0, 100.0) / 100.0;
            let value = min + (max - min) * ratio;
            value.is_finite().then_some(value)
        }
        Threshold::Percentile(percent) => {
            if !percent.is_finite() || sorted.is_empty() {
                return None;
            }
            if sorted.len() == 1 {
                return Some(sorted[0]);
            }
            let ratio = percent.clamp(0.0, 100.0) / 100.0;
            let pos = ratio * (sorted.len() - 1) as f64;
            let lo = pos.floor() as usize;
            let hi = pos.ceil() as usize;
            let frac = pos - lo as f64;
            let value = sorted[lo] + (sorted[hi] - sorted[lo]) * frac;
            value.is_finite().then_some(value)
        }
    }
}

fn resolve_scale(scale: &ColorScale, sorted: &[f64]) -> ResolvedScale {
    let invalid = ResolvedScale {
        min_value: 0.0,
        min_color: scale.min.color,
        mid: None,
        max_value: 0.0,
        max_color: scale.max.color,
        valid: false,
    };
    let (Some(min_value), Some(max_value)) = (
        resolve_threshold(scale.min.threshold, sorted),
        resolve_threshold(scale.max.threshold, sorted),
    ) else {
        return invalid;
    };
    if min_value > max_value {
        return invalid;
    }
    let mid = match scale.mid {
        Some(stop) => {
            let Some(value) = resolve_threshold(stop.threshold, sorted) else {
                return invalid;
            };
            Some((value.clamp(min_value, max_value), stop.color))
        }
        None => None,
    };
    ResolvedScale {
        min_value,
        min_color: scale.min.color,
        mid,
        max_value,
        max_color: scale.max.color,
        valid: true,
    }
}

impl ResolvedScale {
    fn color_for(&self, value: f64) -> Option<Color> {
        if !self.valid || !value.is_finite() {
            return None;
        }
        if value <= self.min_value {
            return Some(self.min_color);
        }
        if value >= self.max_value {
            return Some(self.max_color);
        }
        match self.mid {
            None => {
                let span = self.max_value - self.min_value;
                if span <= 0.0 {
                    Some(self.min_color)
                } else {
                    Some(self.min_color.lerp(self.max_color, (value - self.min_value) / span))
                }
            }
            Some((mid_value, mid_color)) => {
                if value <= mid_value {
                    let span = mid_value - self.min_value;
                    if span <= 0.0 {
                        Some(mid_color)
                    } else {
                        Some(self.min_color.lerp(mid_color, (value - self.min_value) / span))
                    }
                } else {
                    let span = self.max_value - mid_value;
                    if span <= 0.0 {
                        Some(self.max_color)
                    } else {
                        Some(mid_color.lerp(self.max_color, (value - mid_value) / span))
                    }
                }
            }
        }
    }
}

fn resolve_bar(bar: &DataBar, sorted: &[f64]) -> ResolvedBar {
    let invalid = ResolvedBar {
        low: 0.0,
        high: 0.0,
        color: bar.color,
        negative_color: bar.negative_color.unwrap_or(bar.color),
        valid: false,
    };
    let edge = |threshold, end: Option<&f64>, zero: fn(f64, f64) -> f64| match threshold {
        Threshold::Auto => end.map(|end| zero(*end, 0.0)),
        threshold => resolve_threshold(threshold, sorted),
    };
    let (Some(low), Some(high)) =
        (edge(bar.min, sorted.first(), f64::min), edge(bar.max, sorted.last(), f64::max))
    else {
        return invalid;
    };
    if low > high {
        return invalid;
    }
    ResolvedBar {
        low,
        high,
        color: bar.color,
        negative_color: bar.negative_color.unwrap_or(bar.color),
        valid: true,
    }
}

impl ResolvedBar {
    fn bar_for(&self, value: f64) -> Option<Bar> {
        if !self.valid || !value.is_finite() {
            return None;
        }
        if self.low >= 0.0 {
            let span = self.high - self.low;
            let length = if span <= 0.0 {
                if value > 0.0 && value >= self.low { 1.0 } else { 0.0 }
            } else {
                ((value - self.low) / span).clamp(0.0, 1.0)
            };
            return Some(Bar { start: 0.0, length, axis: 0.0, negative: false, color: self.color });
        }
        if self.high <= 0.0 {
            let span = self.high - self.low;
            let length = if span <= 0.0 {
                if value < 0.0 && value <= self.high { 1.0 } else { 0.0 }
            } else {
                ((self.high - value) / span).clamp(0.0, 1.0)
            };
            return Some(Bar {
                start: (1.0 - length).clamp(0.0, 1.0),
                length,
                axis: 1.0,
                negative: value < 0.0,
                color: self.negative_color,
            });
        }
        // 正と負が混在するときは、0 の位置に軸を置く。
        let span = self.high - self.low;
        let axis = (-self.low / span).clamp(0.0, 1.0);
        if value >= 0.0 {
            let length = (value / span).clamp(0.0, 1.0 - axis);
            Some(Bar { start: axis, length, axis, negative: false, color: self.color })
        } else {
            let length = ((-value) / span).clamp(0.0, axis);
            Some(Bar {
                start: (axis - length).clamp(0.0, axis),
                length,
                axis,
                negative: true,
                color: self.negative_color,
            })
        }
    }
}

fn is_blank(value: &Value) -> bool {
    matches!(value, Value::Empty) || matches!(value, Value::Text(text) if text.is_empty())
}

fn value_as_text(value: &Value) -> Option<Cow<'_, str>> {
    match value {
        Value::Empty => Some(Cow::Borrowed("")),
        Value::Text(text) => Some(Cow::Borrowed(text.as_str())),
        Value::Number(number) => number.is_finite().then(|| Cow::Owned(format::plain(*number))),
        Value::Bool(on) => Some(Cow::Borrowed(if *on { "TRUE" } else { "FALSE" })),
        Value::Error(_) => None,
    }
}

fn content_value(content: &Content) -> Cow<'_, Value> {
    match content {
        Content::Empty => Cow::Owned(Value::Empty),
        Content::Number(n) => Cow::Owned(Value::Number(*n)),
        Content::Text(s) => Cow::Owned(Value::Text(s.clone())),
        Content::Bool(b) => Cow::Owned(Value::Bool(*b)),
        Content::Error(e) => Cow::Owned(Value::Error(*e)),
        Content::Kept(kept) => Cow::Borrowed(&kept.value),
        Content::Formula(_) => Cow::Owned(Value::Empty),
    }
}

/// 行または列の挿入に合わせて、規則の対象範囲と数式条件の参照を動かす。
pub fn insert_lines(rules: &mut Vec<Rule>, axis: Axis, at: u32, count: u32) {
    shift_rules(rules, axis, at, count, true);
}

/// 行または列の削除に合わせて、規則の対象範囲と数式条件の参照を動かす。
/// 対象の範囲がすべて消えた規則は除く。
pub fn delete_lines(rules: &mut Vec<Rule>, axis: Axis, at: u32, count: u32) {
    shift_rules(rules, axis, at, count, false);
}

fn shift_rules(rules: &mut Vec<Rule>, axis: Axis, at: u32, count: u32, insert: bool) {
    if at == 0 || count == 0 || at > axis.limit() {
        return;
    }
    rules.retain_mut(|rule| {
        rule.areas = rule
            .areas
            .iter()
            .copied()
            .filter_map(|area| shift_area(area, axis, at, count, insert))
            .collect();
        if rule.areas.is_empty() {
            return false;
        }
        if let RuleKind::Format { condition: Condition::Formula(text), .. } = &mut rule.kind {
            *text = shift_formula(text, axis, at, count, insert);
        }
        true
    });
}

// ---- validation.rs・suggest.rs とも共用する内部関数 ----

/// ブックの中身や履歴を変えずに、指定したセルの位置で数式を1回だけ評価する。
pub(crate) fn eval_formula(book: &Book, sheet: usize, formula: &str, at: Pos) -> Value {
    if !at.is_valid() || book.sheets.get(sheet).is_none() {
        return Value::Error(ErrorKind::Ref);
    }
    let Ok(tree) = formualizer::parse::parser::parse(formula) else {
        return Value::Error(ErrorKind::Value);
    };
    eval_ast(book, sheet, &tree, at)
}

/// 構文木を、ブックの中身や履歴を変えずに1回だけ評価する。
pub(crate) fn eval_ast(book: &Book, sheet: usize, tree: &formualizer::ASTNode, at: Pos) -> Value {
    match eval_literal(book, sheet, tree, at) {
        Ok(value) => Value::from(value),
        Err(kind) => Value::Error(kind),
    }
}

/// `eval_ast` と同じで、結果の行と列の数も返す。
pub(crate) fn eval_shape(
    book: &Book,
    sheet: usize,
    tree: &formualizer::ASTNode,
    at: Pos,
) -> (usize, usize, Value) {
    match eval_literal(book, sheet, tree, at) {
        Ok(value) => {
            let (rows, columns) = match &value {
                LiteralValue::Array(rows) => (rows.len(), rows.first().map_or(0, Vec::len)),
                _ => (1, 1),
            };
            (rows, columns, Value::from(value))
        }
        Err(kind) => (1, 1, Value::Error(kind)),
    }
}

fn eval_literal(
    book: &Book,
    sheet: usize,
    tree: &formualizer::ASTNode,
    at: Pos,
) -> std::result::Result<LiteralValue, ErrorKind> {
    let data = book.sheets.get(sheet).filter(|_| at.is_valid()).ok_or(ErrorKind::Ref)?;
    let engine = book.engine.engine();
    let sheet_id = engine.sheet_id(&data.name).ok_or(ErrorKind::Ref)?;
    if book.check_references(tree).is_err() {
        return Err(ErrorKind::Ref);
    }
    let cell_ref = CellRef::new(sheet_id, Coord::from_excel(at.row, at.column, true, true));
    let interp = Interpreter::new_with_cell(engine, &data.name, cell_ref);
    match interp.evaluate_ast(tree) {
        Ok(calc) => Ok(calc.into_literal()),
        Err(error) => Err(error.kind),
    }
}

pub(crate) fn is_truthy(value: &Value) -> bool {
    match *value {
        Value::Bool(on) => on,
        Value::Number(number) => number.is_finite() && number != 0.0,
        _ => false,
    }
}

pub(crate) fn ensure_equals(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.starts_with('=') { trimmed.to_owned() } else { format!("={trimmed}") }
}

/// 逆向きの範囲を正向きにし、表の有効範囲に収める。完全に範囲外なら `None`。
pub(crate) fn normalize_area(area: Area) -> Option<Area> {
    let r0 = area.first.row.min(area.last.row);
    let r1 = area.first.row.max(area.last.row);
    let c0 = area.first.column.min(area.last.column);
    let c1 = area.first.column.max(area.last.column);
    if r1 == 0 || c1 == 0 || r0 > MAX_ROWS || c0 > MAX_COLUMNS {
        return None;
    }
    Some(Area {
        first: Pos::new(r0.max(1), c0.max(1)),
        last: Pos::new(r1.min(MAX_ROWS), c1.min(MAX_COLUMNS)),
    })
}

pub(crate) fn areas_bounds_and_origin(areas: &[Area]) -> Option<(Area, Pos)> {
    let first = *areas.first()?;
    let mut min_row = first.first.row;
    let mut max_row = first.last.row;
    let mut min_col = first.first.column;
    let mut max_col = first.last.column;
    for area in &areas[1..] {
        min_row = min_row.min(area.first.row);
        max_row = max_row.max(area.last.row);
        min_col = min_col.min(area.first.column);
        max_col = max_col.max(area.last.column);
    }
    let bounds = Area { first: Pos::new(min_row, min_col), last: Pos::new(max_row, max_col) };
    Some((bounds, bounds.first))
}

pub(crate) fn shift_area(
    area: Area,
    axis: Axis,
    at: u32,
    count: u32,
    insert: bool,
) -> Option<Area> {
    let area = normalize_area(area)?;
    let (rows, cols) = match axis {
        Axis::Rows => (
            shift_span([area.first.row, area.last.row], axis, at, count, insert)?,
            [area.first.column, area.last.column],
        ),
        Axis::Columns => (
            [area.first.row, area.last.row],
            shift_span([area.first.column, area.last.column], axis, at, count, insert)?,
        ),
    };
    Some(Area { first: Pos::new(rows[0], cols[0]), last: Pos::new(rows[1], cols[1]) })
}

fn shift_span(span: [u32; 2], axis: Axis, at: u32, count: u32, insert: bool) -> Option<[u32; 2]> {
    let limit = axis.limit();
    // 行全体・列全体は、挿入・削除しても全体のまま。
    if span == [1, limit] {
        return Some(span);
    }
    let [mut start, mut end] = span;
    if insert {
        if start >= at {
            start = start.saturating_add(count);
        }
        if end >= at {
            end = end.saturating_add(count);
        }
        (start <= limit).then(|| [start, end.min(limit)])
    } else {
        let last = at.saturating_add(count).saturating_sub(1);
        if start >= at {
            start = if start > last { start - count } else { at };
        }
        if end >= at {
            end = if end > last { end - count } else { at - 1 };
        }
        (start <= end).then_some([start, end])
    }
}

/// 自シートの参照を、行・列の挿入と削除に合わせて書き換える。消えた参照は `#REF!`。
pub(crate) fn shift_formula(text: &str, axis: Axis, at: u32, count: u32, insert: bool) -> String {
    if at == 0 || count == 0 || at > axis.limit() {
        return text.to_owned();
    }
    refs::rewrite(text, |found| {
        if found.external || found.sheet.is_some() {
            return None;
        }
        let shape = found.shape?;
        let moved = shift_shape(shape, axis, at, count, insert);
        (moved != Some(shape))
            .then(|| moved.map_or_else(|| "#REF!".to_owned(), |shape| shape.to_string()))
    })
}

fn shift_shape(shape: Shape, axis: Axis, at: u32, count: u32, insert: bool) -> Option<Shape> {
    let area = shift_area(shape.into(), axis, at, count, insert)?;
    let line = |old: Line, pos: u32| Line { at: pos, ..old };
    Some(match shape {
        Shape::Cell { row, column } => {
            Shape::Cell { row: line(row, area.first.row), column: line(column, area.first.column) }
        }
        Shape::Area { rows, columns } => Shape::Area {
            rows: [line(rows[0], area.first.row), line(rows[1], area.last.row)],
            columns: [line(columns[0], area.first.column), line(columns[1], area.last.column)],
        },
        Shape::Rows([a, b]) => Shape::Rows([line(a, area.first.row), line(b, area.last.row)]),
        Shape::Columns([a, b]) => {
            Shape::Columns([line(a, area.first.column), line(b, area.last.column)])
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::Cell;

    const RED: Color = Color::new(220, 40, 40);
    const GREEN: Color = Color::new(40, 180, 80);
    const BLUE: Color = Color::new(40, 100, 220);
    const YELLOW: Color = Color::new(240, 200, 40);

    fn book_with(cells: &[(Pos, Content)]) -> Book {
        let mut book = Book::new();
        let list = cells.iter().map(|(at, content)| (*at, Cell::from(content.clone()))).collect();
        book.set_cells(0, "準備", list).unwrap();
        book
    }

    fn format_rule(
        areas: Vec<Area>,
        priority: u32,
        stop_if_true: bool,
        condition: Condition,
        format: Format,
    ) -> Rule {
        Rule { areas, priority, stop_if_true, kind: RuleKind::Format { condition, format } }
    }

    #[test]
    fn compare_operators_and_edge_values() {
        assert!(Compare::GreaterThan.matches(10.0, 5.0, None));
        assert!(!Compare::GreaterThan.matches(5.0, 5.0, None));
        assert!(Compare::GreaterOrEqual.matches(5.0, 5.0, None));
        assert!(Compare::LessThan.matches(4.0, 5.0, None));
        assert!(Compare::LessOrEqual.matches(5.0, 5.0, None));
        assert!(Compare::Equal.matches(5.0, 5.0, None));
        assert!(Compare::NotEqual.matches(4.0, 5.0, None));
        assert!(Compare::Between.matches(7.0, 5.0, Some(10.0)));
        // 逆向きの境界でも間として扱う。
        assert!(Compare::Between.matches(7.0, 10.0, Some(5.0)));
        assert!(Compare::Between.matches(5.0, 5.0, Some(10.0)));
        assert!(!Compare::NotBetween.matches(7.0, 5.0, Some(10.0)));
        assert!(Compare::NotBetween.matches(11.0, 5.0, Some(10.0)));
        // NaN・無限大・第2引数の欠落では panic せず false。
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(!Compare::GreaterThan.matches(bad, 0.0, None));
            assert!(!Compare::NotEqual.matches(bad, 0.0, None));
            assert!(!Compare::Equal.matches(1.0, bad, None));
            assert!(!Compare::Between.matches(5.0, 1.0, Some(bad)));
        }
        assert!(!Compare::Between.matches(5.0, 1.0, None));
        assert!(!Compare::NotBetween.matches(5.0, 1.0, None));
    }

    #[test]
    fn text_blank_and_error_conditions() {
        let book = book_with(&[
            (Pos::new(1, 1), Content::Text("東京支店".into())),
            (Pos::new(2, 1), Content::Text("大阪支社".into())),
            (Pos::new(3, 1), Content::Text("Hello World".into())),
            (Pos::new(4, 1), Content::Empty),
            (Pos::new(5, 1), Content::Error(ErrorKind::Div)),
            (Pos::new(6, 1), Content::Text(String::new())),
        ]);
        let col = vec![Area::parse("A1:A6").unwrap()];
        let rules = vec![
            format_rule(
                col.clone(),
                1,
                false,
                Condition::Text { op: TextMatch::StartsWith, query: "hello".into() },
                Format { text: Some(BLUE), ..Default::default() },
            ),
            format_rule(
                col.clone(),
                2,
                false,
                Condition::Text { op: TextMatch::EndsWith, query: "支店".into() },
                Format { text: Some(GREEN), ..Default::default() },
            ),
            format_rule(
                col.clone(),
                3,
                false,
                Condition::Text { op: TextMatch::Contains, query: "支".into() },
                Format { bold: Some(true), ..Default::default() },
            ),
            format_rule(
                col.clone(),
                4,
                false,
                Condition::Text { op: TextMatch::NotContains, query: "支".into() },
                Format { italic: Some(true), ..Default::default() },
            ),
            format_rule(
                col.clone(),
                5,
                false,
                Condition::Blank,
                Format { fill: Some(YELLOW), ..Default::default() },
            ),
            format_rule(
                col.clone(),
                6,
                false,
                Condition::NotBlank,
                Format { underline: Some(true), ..Default::default() },
            ),
            format_rule(
                col.clone(),
                7,
                false,
                Condition::Error,
                Format { fill: Some(RED), ..Default::default() },
            ),
            format_rule(
                col,
                8,
                false,
                Condition::NotError,
                Format { strike: Some(false), ..Default::default() },
            ),
        ];
        let eval = Evaluator::new(&book, 0, &rules);

        let a1 = eval.evaluate(&book, 0, Pos::new(1, 1)).unwrap();
        assert_eq!(a1.text, Some(GREEN));
        assert_eq!(a1.bold, Some(true));
        assert_eq!(a1.italic, None);
        assert_eq!(a1.underline, Some(true));
        assert_eq!(a1.strike, Some(false));

        let a3 = eval.evaluate(&book, 0, Pos::new(3, 1)).unwrap();
        assert_eq!(a3.text, Some(BLUE));
        assert_eq!(a3.italic, Some(true));

        let a4 = eval.evaluate(&book, 0, Pos::new(4, 1)).unwrap();
        assert_eq!(a4.fill, Some(YELLOW));
        assert_eq!(a4.underline, None);
        let a6 = eval.evaluate(&book, 0, Pos::new(6, 1)).unwrap();
        assert_eq!(a6.fill, Some(YELLOW));

        let a5 = eval.evaluate(&book, 0, Pos::new(5, 1)).unwrap();
        assert_eq!(a5.fill, Some(RED));
        assert_eq!(a5.italic, None);
        assert_eq!(a5.strike, None);
    }

    #[test]
    fn duplicate_unique_rank_and_average() {
        let book = book_with(&[
            (Pos::new(1, 1), Content::Number(10.0)),
            (Pos::new(2, 1), Content::Number(20.0)),
            (Pos::new(3, 1), Content::Number(30.0)),
            (Pos::new(4, 1), Content::Number(30.0)),
            (Pos::new(5, 1), Content::Number(50.0)),
            (Pos::new(6, 1), Content::Text("Apple".into())),
            (Pos::new(7, 1), Content::Text("apple".into())),
        ]);
        // 重複する2つの Area を渡しても、二重に数えない。
        let areas = vec![Area::parse("A1:A5").unwrap(), Area::parse("A3:A7").unwrap()];
        let rules = vec![
            format_rule(
                areas.clone(),
                1,
                false,
                Condition::Duplicate,
                Format { fill: Some(RED), ..Default::default() },
            ),
            format_rule(
                areas.clone(),
                2,
                false,
                Condition::Unique,
                Format { fill: Some(BLUE), ..Default::default() },
            ),
            format_rule(
                areas.clone(),
                3,
                false,
                Condition::Rank(Rank { top: true, percent: false, count: 2.0 }),
                Format { bold: Some(true), ..Default::default() },
            ),
            format_rule(
                areas.clone(),
                4,
                false,
                Condition::Rank(Rank { top: false, percent: true, count: 25.0 }),
                Format { italic: Some(true), ..Default::default() },
            ),
            format_rule(
                areas,
                5,
                false,
                Condition::Average(Average::Above),
                Format { underline: Some(true), ..Default::default() },
            ),
        ];
        let eval = Evaluator::new(&book, 0, &rules);

        let a1 = eval.evaluate(&book, 0, Pos::new(1, 1)).unwrap();
        assert_eq!(
            (a1.fill, a1.bold, a1.italic, a1.underline),
            (Some(BLUE), None, Some(true), None)
        );

        let a3 = eval.evaluate(&book, 0, Pos::new(3, 1)).unwrap();
        assert_eq!(
            (a3.fill, a3.bold, a3.italic, a3.underline),
            (Some(RED), Some(true), None, Some(true))
        );

        let a5 = eval.evaluate(&book, 0, Pos::new(5, 1)).unwrap();
        assert_eq!(
            (a5.fill, a5.bold, a5.italic, a5.underline),
            (Some(BLUE), Some(true), None, Some(true))
        );

        let a6 = eval.evaluate(&book, 0, Pos::new(6, 1)).unwrap();
        assert_eq!(a6.fill, Some(RED));
        assert_eq!(eval.evaluate(&book, 0, Pos::new(8, 1)), None);

        // 平均の境界（等しい値）と無効な順位指定。
        let eq_book = book_with(&[
            (Pos::new(1, 1), Content::Number(10.0)),
            (Pos::new(2, 1), Content::Number(20.0)),
            (Pos::new(3, 1), Content::Number(30.0)),
        ]);
        let col = vec![Area::parse("A1:A3").unwrap()];
        let eq_rules = vec![
            format_rule(
                col.clone(),
                1,
                false,
                Condition::Average(Average::AboveOrEqual),
                Format { bold: Some(true), ..Default::default() },
            ),
            format_rule(
                col.clone(),
                2,
                false,
                Condition::Average(Average::BelowOrEqual),
                Format { italic: Some(true), ..Default::default() },
            ),
            format_rule(
                col,
                3,
                false,
                Condition::Rank(Rank { top: true, percent: false, count: f64::NAN }),
                Format { underline: Some(true), ..Default::default() },
            ),
        ];
        let eq_eval = Evaluator::new(&eq_book, 0, &eq_rules);
        let mid = eq_eval.evaluate(&eq_book, 0, Pos::new(2, 1)).unwrap();
        assert_eq!((mid.bold, mid.italic, mid.underline), (Some(true), Some(true), None));
    }

    #[test]
    fn color_scale_two_three_and_edge_cases() {
        let book = book_with(&[
            (Pos::new(1, 1), Content::Number(0.0)),
            (Pos::new(2, 1), Content::Number(50.0)),
            (Pos::new(3, 1), Content::Number(100.0)),
            (Pos::new(4, 1), Content::Text("文字".into())),
        ]);
        let two = Rule {
            areas: vec![Area::parse("A1:A4").unwrap()],
            priority: 1,
            stop_if_true: false,
            kind: RuleKind::ColorScale(ColorScale {
                min: ColorStop { threshold: Threshold::Min, color: Color::new(0, 0, 0) },
                mid: None,
                max: ColorStop { threshold: Threshold::Max, color: Color::new(200, 100, 50) },
            }),
        };
        let eval = Evaluator::new(&book, 0, &[two]);
        assert_eq!(
            eval.evaluate(&book, 0, Pos::new(1, 1)).unwrap().scale,
            Some(Color::new(0, 0, 0))
        );
        assert_eq!(
            eval.evaluate(&book, 0, Pos::new(2, 1)).unwrap().scale,
            Some(Color::new(100, 50, 25))
        );
        assert_eq!(
            eval.evaluate(&book, 0, Pos::new(3, 1)).unwrap().scale,
            Some(Color::new(200, 100, 50))
        );
        assert_eq!(eval.evaluate(&book, 0, Pos::new(4, 1)), None);

        // 3色（百分位とパーセント）。
        let three = Rule {
            areas: vec![Area::parse("A1:A3").unwrap()],
            priority: 1,
            stop_if_true: false,
            kind: RuleKind::ColorScale(ColorScale {
                min: ColorStop { threshold: Threshold::Percent(0.0), color: RED },
                mid: Some(ColorStop { threshold: Threshold::Percentile(50.0), color: YELLOW }),
                max: ColorStop { threshold: Threshold::Number(100.0), color: GREEN },
            }),
        };
        let eval = Evaluator::new(&book, 0, &[three]);
        assert_eq!(eval.evaluate(&book, 0, Pos::new(2, 1)).unwrap().scale, Some(YELLOW));

        // すべて同じ値や、最小 > 最大、空の範囲でも panic しない。
        let flat = book_with(&[
            (Pos::new(1, 1), Content::Number(10.0)),
            (Pos::new(2, 1), Content::Number(10.0)),
        ]);
        let flat_rule = Rule {
            areas: vec![Area::parse("A1:A2").unwrap()],
            priority: 1,
            stop_if_true: false,
            kind: RuleKind::ColorScale(ColorScale {
                min: ColorStop { threshold: Threshold::Min, color: RED },
                mid: None,
                max: ColorStop { threshold: Threshold::Max, color: GREEN },
            }),
        };
        let eval = Evaluator::new(&flat, 0, &[flat_rule]);
        assert_eq!(eval.evaluate(&flat, 0, Pos::new(1, 1)).unwrap().scale, Some(RED));

        let broken = Rule {
            areas: vec![Area::parse("A1:A2").unwrap()],
            priority: 1,
            stop_if_true: false,
            kind: RuleKind::ColorScale(ColorScale {
                min: ColorStop { threshold: Threshold::Number(100.0), color: RED },
                mid: None,
                max: ColorStop { threshold: Threshold::Number(0.0), color: GREEN },
            }),
        };
        let eval = Evaluator::new(&flat, 0, &[broken]);
        assert_eq!(eval.evaluate(&flat, 0, Pos::new(1, 1)), None);
    }

    #[test]
    fn data_bar_positive_negative_and_mixed() {
        let book = book_with(&[
            (Pos::new(1, 1), Content::Number(-50.0)),
            (Pos::new(2, 1), Content::Number(0.0)),
            (Pos::new(3, 1), Content::Number(100.0)),
            (Pos::new(4, 1), Content::Number(150.0)),
        ]);
        let mixed = Rule {
            areas: vec![Area::parse("A1:A4").unwrap()],
            priority: 1,
            stop_if_true: false,
            kind: RuleKind::DataBar(DataBar {
                min: Threshold::Min,
                max: Threshold::Max,
                color: BLUE,
                negative_color: Some(RED),
            }),
        };
        let eval = Evaluator::new(&book, 0, &[mixed]);
        let neg = eval.evaluate(&book, 0, Pos::new(1, 1)).unwrap().bar.unwrap();
        assert!((neg.axis - 0.25).abs() < 1e-9);
        assert!((neg.start - 0.0).abs() < 1e-9);
        assert!((neg.length - 0.25).abs() < 1e-9);
        assert!(neg.negative);
        assert_eq!(neg.color, RED);

        let pos = eval.evaluate(&book, 0, Pos::new(3, 1)).unwrap().bar.unwrap();
        assert!((pos.start - 0.25).abs() < 1e-9);
        assert!((pos.length - 0.5).abs() < 1e-9);
        assert!(!pos.negative);
        assert_eq!(pos.color, BLUE);

        let all_neg = Rule {
            areas: vec![Area::parse("A1:A2").unwrap()],
            priority: 1,
            stop_if_true: false,
            kind: RuleKind::DataBar(DataBar {
                min: Threshold::Min,
                max: Threshold::Max,
                color: BLUE,
                negative_color: Some(RED),
            }),
        };
        let eval = Evaluator::new(&book, 0, &[all_neg]);
        let bar = eval.evaluate(&book, 0, Pos::new(1, 1)).unwrap().bar.unwrap();
        assert_eq!((bar.axis, bar.start, bar.length, bar.negative), (1.0, 0.0, 1.0, true));
    }

    #[test]
    fn priority_merging_scale_vs_fill_and_stop_if_true() {
        let book = book_with(&[(Pos::new(1, 1), Content::Number(50.0))]);
        let area = vec![Area::parse("A1:A1").unwrap()];
        let rules = vec![
            format_rule(
                area.clone(),
                10,
                false,
                Condition::Compare { op: Compare::GreaterThan, first: 0.0, second: None },
                Format {
                    fill: Some(GREEN),
                    bold: Some(false),
                    italic: Some(true),
                    ..Default::default()
                },
            ),
            format_rule(
                area.clone(),
                1,
                false,
                Condition::Compare { op: Compare::GreaterThan, first: 10.0, second: None },
                Format { text: Some(RED), bold: Some(true), ..Default::default() },
            ),
            format_rule(
                area.clone(),
                5,
                true,
                Condition::Compare { op: Compare::GreaterThan, first: 20.0, second: None },
                Format { fill: Some(YELLOW), ..Default::default() },
            ),
            // 優先度 6 のカラースケールは、優先度 5 で止まるため付かない。
            Rule {
                areas: area.clone(),
                priority: 6,
                stop_if_true: false,
                kind: RuleKind::ColorScale(ColorScale {
                    min: ColorStop { threshold: Threshold::Number(0.0), color: BLUE },
                    mid: None,
                    max: ColorStop { threshold: Threshold::Number(100.0), color: RED },
                }),
            },
        ];
        let eval = Evaluator::new(&book, 0, &rules);
        let got = eval.evaluate(&book, 0, Pos::new(1, 1)).unwrap();
        assert_eq!(got.text, Some(RED));
        assert_eq!(got.bold, Some(true));
        assert_eq!(got.fill, Some(YELLOW));
        assert_eq!(got.scale, None);
        assert_eq!(got.background(), Some(YELLOW));
        assert_eq!(got.italic, None);

        // カラースケールが通常の塗りより優先度が高いときは、カラースケールが勝つ。
        let scale_first = vec![
            Rule {
                areas: area.clone(),
                priority: 1,
                stop_if_true: false,
                kind: RuleKind::ColorScale(ColorScale {
                    min: ColorStop { threshold: Threshold::Number(0.0), color: BLUE },
                    mid: None,
                    max: ColorStop { threshold: Threshold::Number(100.0), color: BLUE },
                }),
            },
            format_rule(
                area,
                2,
                false,
                Condition::Compare { op: Compare::GreaterThan, first: 0.0, second: None },
                Format { fill: Some(YELLOW), bold: Some(true), ..Default::default() },
            ),
        ];
        let eval = Evaluator::new(&book, 0, &scale_first);
        let got = eval.evaluate(&book, 0, Pos::new(1, 1)).unwrap();
        assert_eq!(got.fill, None);
        assert_eq!(got.scale, Some(BLUE));
        assert_eq!(got.background(), Some(BLUE));
        assert_eq!(got.bold, Some(true));
    }

    #[test]
    fn formula_condition_evaluates_on_book_and_rebuilds_after_edit() {
        let mut book = book_with(&[
            (Pos::new(1, 1), Content::Number(15.0)),
            (Pos::new(2, 2), Content::Number(10.0)),
            (Pos::new(4, 3), Content::Number(20.0)),
        ]);
        // 逆向きに指定された範囲でも、左上は B2。
        let reverse = Area { first: Pos::new(5, 4), last: Pos::new(2, 2) };
        let rules = vec![
            format_rule(
                vec![reverse],
                1,
                false,
                Condition::Formula("B2>$A$1".into()),
                Format { bold: Some(true), ..Default::default() },
            ),
            // 壊れた数式やエラーになる数式でも panic せず不一致になる。
            format_rule(
                vec![reverse],
                2,
                false,
                Condition::Formula("=1/0".into()),
                Format { italic: Some(true), ..Default::default() },
            ),
            format_rule(
                vec![reverse],
                3,
                false,
                Condition::Formula("=SUM(".into()),
                Format { underline: Some(true), ..Default::default() },
            ),
        ];
        let eval = Evaluator::new(&book, 0, &rules);
        // B2=10 <= A1=15 なので不一致。C4=20 > A1=15 なので一致。
        assert_eq!(eval.evaluate(&book, 0, Pos::new(2, 2)), None);
        let c4 = eval.evaluate(&book, 0, Pos::new(4, 3)).unwrap();
        assert_eq!((c4.bold, c4.italic, c4.underline), (Some(true), None, None));

        // 値を変えて評価器を作り直すと、新しい値で判定される。
        book.set_cells(0, "変更", vec![(Pos::new(1, 1), Cell::from(Content::Number(25.0)))])
            .unwrap();
        let rebuilt = Evaluator::new(&book, 0, &rules);
        assert_eq!(rebuilt.evaluate(&book, 0, Pos::new(4, 3)), None);
    }

    #[test]
    fn full_column_range_scans_only_used_cells() {
        let book = book_with(&[
            (Pos::new(1, 1), Content::Number(10.0)),
            (Pos::new(1_000_000, 1), Content::Number(30.0)),
        ]);
        let rule = format_rule(
            vec![Area::parse("A:A").unwrap()],
            1,
            false,
            Condition::Average(Average::Above),
            Format { bold: Some(true), ..Default::default() },
        );
        let eval = Evaluator::new(&book, 0, &[rule]);
        assert_eq!(eval.evaluate(&book, 0, Pos::new(1, 1)), None);
        assert_eq!(eval.evaluate(&book, 0, Pos::new(1_000_000, 1)).unwrap().bold, Some(true));
    }

    #[test]
    fn insert_and_delete_lines_update_areas_and_formulas() {
        let mut rules = vec![
            format_rule(
                vec![Area::parse("A2:B5").unwrap()],
                1,
                false,
                Condition::Formula("=A2+$B$4+Sheet2!A2".into()),
                Format { bold: Some(true), ..Default::default() },
            ),
            format_rule(
                vec![Area::parse("A2:A3").unwrap()],
                2,
                false,
                Condition::Blank,
                Format { fill: Some(RED), ..Default::default() },
            ),
            format_rule(
                vec![Area::parse("C:C").unwrap()],
                3,
                false,
                Condition::NotBlank,
                Format { italic: Some(true), ..Default::default() },
            ),
        ];

        insert_lines(&mut rules, Axis::Rows, 3, 2);
        assert_eq!(rules[0].areas, vec![Area::parse("A2:B7").unwrap()]);
        assert_eq!(
            rules[0].kind,
            RuleKind::Format {
                condition: Condition::Formula("=A2+$B$6+Sheet2!A2".into()),
                format: Format { bold: Some(true), ..Default::default() },
            }
        );
        assert_eq!(rules[1].areas, vec![Area::parse("A2:A5").unwrap()]);
        assert_eq!(rules[2].areas, vec![Area::parse("C:C").unwrap()]);

        // 2〜5行目を消すと、2つ目の規則は対象範囲が消えて除かれ、1つ目は縮み数式の A2 が #REF!。
        delete_lines(&mut rules, Axis::Rows, 2, 4);
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].areas, vec![Area::parse("A2:B3").unwrap()]);
        assert_eq!(
            rules[0].kind,
            RuleKind::Format {
                condition: Condition::Formula("=#REF!+$B$2+Sheet2!A2".into()),
                format: Format { bold: Some(true), ..Default::default() },
            }
        );
        // C列を削除すると、全列規則 C:C も消える。
        delete_lines(&mut rules, Axis::Columns, 3, 1);
        assert_eq!(rules.len(), 1);
    }
}
