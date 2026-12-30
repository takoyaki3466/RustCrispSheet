//! M5 の状態機械（条件付き書式と入力規則の編集、入力の判定、候補の一覧）。GPUI に依存しない。

use rust_crisp_sheet_core::condition::{
    Average, Color, ColorScale, ColorStop, Compare, Condition, DataBar, Format, Rank, Rule,
    RuleKind, TextMatch, Threshold,
};
use rust_crisp_sheet_core::help;
use rust_crisp_sheet_core::input::{Input, interpret};
use rust_crisp_sheet_core::suggest::{self, Guess};
use rust_crisp_sheet_core::validation::{
    self, BookSource, Kind, ListSource, Message, Outcome, Severity, Source as _,
};
use rust_crisp_sheet_core::{
    Area, Book, ColumnKind, Content, EditError, Pos, Value, format, functions, refs,
};

use crate::grid::m4::SidePanel;
use crate::grid::state::WorkspaceState;

/// ポップアップの入力欄の数。ポップアップごとに、意味を割り当てる。
pub const FIELDS: usize = 6;

pub const AREA: usize = 0;
pub const FIRST: usize = 1;
pub const SECOND: usize = 2;
pub const PROMPT: usize = 3;
pub const ERROR: usize = 4;

/// 一覧に一度に出す候補の数。
const LIST_LIMIT: usize = 500;
const FUNCTION_LIMIT: usize = 8;

pub const COMPARES: [(&str, Compare); 8] = [
    ("より大きい", Compare::GreaterThan),
    ("以上", Compare::GreaterOrEqual),
    ("より小さい", Compare::LessThan),
    ("以下", Compare::LessOrEqual),
    ("等しい", Compare::Equal),
    ("等しくない", Compare::NotEqual),
    ("範囲内", Compare::Between),
    ("範囲外", Compare::NotBetween),
];

pub const TEXT_MATCHES: [(&str, TextMatch); 4] = [
    ("含む", TextMatch::Contains),
    ("含まない", TextMatch::NotContains),
    ("始まる", TextMatch::StartsWith),
    ("終わる", TextMatch::EndsWith),
];

pub const AVERAGES: [(&str, Average); 4] = [
    ("平均より上", Average::Above),
    ("平均以上", Average::AboveOrEqual),
    ("平均より下", Average::Below),
    ("平均以下", Average::BelowOrEqual),
];

/// 色の組み合わせ。塗りと文字。
pub const FORMATS: [(&str, u32, u32); 5] = [
    ("赤", 0xFFC7CE, 0x9C0006),
    ("黄", 0xFFEB9C, 0x7F4A00),
    ("緑", 0xC6EFCE, 0x006100),
    ("青", 0xDBEAFE, 0x1E40AF),
    ("灰", 0xE5E5EA, 0x3A3A3C),
];

/// カラースケールの色。小さい値から並べる。
pub const SCALES: [(&str, &[u32]); 5] = [
    ("赤から緑", &[0xF8696B, 0xFFEB84, 0x63BE7B]),
    ("緑から赤", &[0x63BE7B, 0xFFEB84, 0xF8696B]),
    ("白から青", &[0xFFFFFF, 0x5A8AC6]),
    ("白から赤", &[0xFFFFFF, 0xF8696B]),
    ("白から緑", &[0xFFFFFF, 0x63BE7B]),
];

pub const BARS: [(&str, u32); 5] =
    [("青", 0x638EC6), ("緑", 0x63C384), ("赤", 0xFF555A), ("橙", 0xFFB628), ("紫", 0xB57EDC)];

/// 条件付き書式の種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CondKind {
    Compare,
    Text,
    Rank,
    Average,
    Duplicate,
    Unique,
    Blank,
    NotBlank,
    Error,
    NotError,
    Formula,
    Scale,
    Bar,
}

pub const COND_KINDS: [(&str, CondKind); 13] = [
    ("値", CondKind::Compare),
    ("文字", CondKind::Text),
    ("上位・下位", CondKind::Rank),
    ("平均", CondKind::Average),
    ("重複", CondKind::Duplicate),
    ("重複なし", CondKind::Unique),
    ("空", CondKind::Blank),
    ("空以外", CondKind::NotBlank),
    ("エラー", CondKind::Error),
    ("エラー以外", CondKind::NotError),
    ("数式", CondKind::Formula),
    ("カラースケール", CondKind::Scale),
    ("データバー", CondKind::Bar),
];

/// 編集中の条件付き書式。
#[derive(Clone, Debug, PartialEq)]
pub struct CondEdit {
    /// 直しているルールの番号。新しいものは `None`。
    pub index: Option<usize>,
    pub kind: CondKind,
    pub op: Compare,
    pub text_op: TextMatch,
    pub top: bool,
    pub percent: bool,
    pub average: Average,
    pub format: Format,
    pub scale: ColorScale,
    pub bar: DataBar,
    pub stop: bool,
    priority: u32,
    /// 直し始めたときのルール。元に戻すなどで変わっていないかを確かめる。
    before: Option<Rule>,
}

/// 条件付き書式のポップアップ。
#[derive(Clone, Debug, PartialEq)]
pub struct ConditionPanel {
    pub doc_id: u64,
    pub sheet: usize,
    /// `None` なら、ルールの一覧を見せる。
    pub edit: Option<CondEdit>,
    pub error: Option<String>,
}

pub fn preset_format((_, fill, text): (&str, u32, u32)) -> Format {
    Format {
        fill: Some(Color::from_rgb(fill)),
        text: Some(Color::from_rgb(text)),
        ..Format::default()
    }
}

pub fn preset_scale(colors: &[u32]) -> ColorScale {
    let stop = |threshold, color| ColorStop { threshold, color: Color::from_rgb(color) };
    ColorScale {
        min: stop(Threshold::Min, colors[0]),
        mid: (colors.len() > 2).then(|| stop(Threshold::Percentile(50.), colors[1])),
        max: stop(Threshold::Max, colors[colors.len() - 1]),
    }
}

pub fn preset_bar(color: u32) -> DataBar {
    DataBar {
        min: Threshold::Auto,
        max: Threshold::Auto,
        color: Color::from_rgb(color),
        negative_color: Some(Color::from_rgb(0xFF0000)),
    }
}

/// 打ち込んだ文字を、セルと同じ決まりで数として読む。日付と時刻も数になる。
fn number(text: &str, what: &str) -> Result<f64, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{what}を入れてください"));
    }
    [ColumnKind::Auto, ColumnKind::Date]
        .into_iter()
        .find_map(|kind| match interpret(text, kind) {
            Input::Number { value, .. } => Some(value),
            _ => None,
        })
        .ok_or_else(|| format!("{what}は数か日付で入れてください"))
}

fn needs_second(op: Compare) -> bool {
    matches!(op, Compare::Between | Compare::NotBetween)
}

impl CondEdit {
    fn new(priority: u32) -> Self {
        Self {
            index: None,
            kind: CondKind::Compare,
            op: Compare::GreaterThan,
            text_op: TextMatch::Contains,
            top: true,
            percent: false,
            average: Average::Above,
            format: preset_format(FORMATS[0]),
            scale: preset_scale(SCALES[0].1),
            bar: preset_bar(BARS[0].1),
            stop: false,
            priority,
            before: None,
        }
    }

    /// ルールを、編集できる形と入力欄の文字にする。
    fn from_rule(index: usize, rule: &Rule) -> (Self, [String; FIELDS]) {
        let mut edit =
            Self { index: Some(index), stop: rule.stop_if_true, ..Self::new(rule.priority) };
        edit.before = Some(rule.clone());
        let mut fields = <[String; FIELDS]>::default();
        fields[AREA] = areas_text(&rule.areas);
        match &rule.kind {
            RuleKind::ColorScale(scale) => {
                edit.kind = CondKind::Scale;
                edit.scale = scale.clone();
            }
            RuleKind::DataBar(bar) => {
                edit.kind = CondKind::Bar;
                edit.bar = bar.clone();
            }
            RuleKind::Format { condition, format } => {
                edit.format = format.clone();
                edit.kind = match condition {
                    Condition::Compare { op, first, second } => {
                        edit.op = *op;
                        fields[FIRST] = format::plain(*first);
                        fields[SECOND] = second.map(format::plain).unwrap_or_default();
                        CondKind::Compare
                    }
                    Condition::Text { op, query } => {
                        edit.text_op = *op;
                        fields[FIRST].clone_from(query);
                        CondKind::Text
                    }
                    Condition::Rank(rank) => {
                        edit.top = rank.top;
                        edit.percent = rank.percent;
                        fields[FIRST] = format::plain(rank.count);
                        CondKind::Rank
                    }
                    Condition::Average(average) => {
                        edit.average = *average;
                        CondKind::Average
                    }
                    Condition::Formula(text) => {
                        fields[FIRST] = with_equals(text);
                        CondKind::Formula
                    }
                    Condition::Blank => CondKind::Blank,
                    Condition::NotBlank => CondKind::NotBlank,
                    Condition::Error => CondKind::Error,
                    Condition::NotError => CondKind::NotError,
                    Condition::Duplicate => CondKind::Duplicate,
                    Condition::Unique => CondKind::Unique,
                };
            }
        }
        (edit, fields)
    }

    pub fn has_second(&self) -> bool {
        self.kind == CondKind::Compare && needs_second(self.op)
    }

    /// 今の条件で使う入力欄。
    pub fn shown_fields(&self) -> Vec<usize> {
        match self.kind {
            CondKind::Compare if self.has_second() => vec![AREA, FIRST, SECOND],
            CondKind::Compare | CondKind::Text | CondKind::Rank | CondKind::Formula => {
                vec![AREA, FIRST]
            }
            _ => vec![AREA],
        }
    }

    fn build(&self, fields: &[String; FIELDS]) -> Result<Rule, String> {
        let first = fields[FIRST].trim();
        let condition = match self.kind {
            CondKind::Compare => Condition::Compare {
                op: self.op,
                first: number(first, "比べる値")?,
                second: if self.has_second() {
                    Some(number(&fields[SECOND], "2つ目の値")?)
                } else {
                    None
                },
            },
            CondKind::Text if first.is_empty() => return Err("文字を入れてください".to_owned()),
            CondKind::Text => Condition::Text { op: self.text_op, query: first.to_owned() },
            CondKind::Rank => {
                let count = number(first, "数")?;
                let most = if self.percent { 100. } else { 1000. };
                if count.fract() != 0. || !(1. ..=most).contains(&count) {
                    return Err(format!("数は 1 から {most} までの整数で入れてください"));
                }
                Condition::Rank(Rank { top: self.top, percent: self.percent, count })
            }
            CondKind::Average => Condition::Average(self.average),
            CondKind::Formula => Condition::Formula(formula(first)?),
            CondKind::Blank => Condition::Blank,
            CondKind::NotBlank => Condition::NotBlank,
            CondKind::Error => Condition::Error,
            CondKind::NotError => Condition::NotError,
            CondKind::Duplicate => Condition::Duplicate,
            CondKind::Unique => Condition::Unique,
            CondKind::Scale | CondKind::Bar => Condition::NotBlank,
        };
        let kind = match self.kind {
            CondKind::Scale => RuleKind::ColorScale(self.scale.clone()),
            CondKind::Bar => RuleKind::DataBar(self.bar.clone()),
            _ if self.format == Format::default() => {
                return Err("書式を選んでください".to_owned());
            }
            _ => RuleKind::Format { condition, format: self.format.clone() },
        };
        Ok(Rule {
            areas: parse_areas(&fields[AREA])?,
            priority: self.priority,
            stop_if_true: self.stop,
            kind,
        })
    }
}

fn with_equals(text: &str) -> String {
    if text.starts_with('=') { text.to_owned() } else { format!("={text}") }
}

fn formula(text: &str) -> Result<String, String> {
    let body = text.trim().trim_start_matches('=').trim();
    if body.is_empty() {
        return Err("数式を入れてください".to_owned());
    }
    Ok(format!("={body}"))
}

pub fn areas_text(areas: &[Area]) -> String {
    areas.iter().map(Area::to_string).collect::<Vec<_>>().join(", ")
}

fn parse_areas(text: &str) -> Result<Vec<Area>, String> {
    let areas = text
        .split([',', '、', ' '])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| Area::parse(part).ok_or_else(|| format!("「{part}」は範囲として読めません")))
        .collect::<Result<Vec<_>, _>>()?;
    if areas.is_empty() { Err("範囲を入れてください".to_owned()) } else { Ok(areas) }
}

fn label_of<T: Copy + PartialEq>(all: &[(&'static str, T)], value: T) -> &'static str {
    all.iter().find(|(_, item)| *item == value).map_or("", |(label, _)| label)
}

/// ルールの内容を、1行で言い表す。
pub fn describe(rule: &Rule) -> String {
    let RuleKind::Format { condition, .. } = &rule.kind else {
        return match rule.kind {
            RuleKind::DataBar(_) => "データバー".to_owned(),
            _ => "カラースケール".to_owned(),
        };
    };
    match condition {
        Condition::Compare { op, first, second } => {
            let first = format::plain(*first);
            match second.filter(|_| needs_second(*op)) {
                Some(second) => {
                    let second = format::plain(second);
                    format!("{first} から {second} の{}", label_of(&COMPARES, *op))
                }
                None => match op {
                    Compare::Equal => format!("{first} に等しい"),
                    Compare::NotEqual => format!("{first} に等しくない"),
                    _ => format!("{first} {}", label_of(&COMPARES, *op)),
                },
            }
        }
        Condition::Text { op, query } => match op {
            TextMatch::Contains => format!("「{query}」を含む"),
            TextMatch::NotContains => format!("「{query}」を含まない"),
            TextMatch::StartsWith => format!("「{query}」で始まる"),
            TextMatch::EndsWith => format!("「{query}」で終わる"),
        },
        Condition::Rank(rank) => format!(
            "{} {}{}",
            if rank.top { "上位" } else { "下位" },
            format::plain(rank.count),
            if rank.percent { "%" } else { "件" }
        ),
        Condition::Average(average) => label_of(&AVERAGES, *average).to_owned(),
        Condition::Duplicate => "重複する値".to_owned(),
        Condition::Unique => "重複しない値".to_owned(),
        Condition::Blank => "空のセル".to_owned(),
        Condition::NotBlank => "空でないセル".to_owned(),
        Condition::Error => "エラーのセル".to_owned(),
        Condition::NotError => "エラーでないセル".to_owned(),
        Condition::Formula(text) => with_equals(text),
    }
}

/// 入力規則の種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckKind {
    List,
    Integer,
    Decimal,
    Date,
    Time,
    Length,
    Formula,
}

pub const CHECK_KINDS: [(&str, CheckKind); 7] = [
    ("一覧", CheckKind::List),
    ("整数", CheckKind::Integer),
    ("小数", CheckKind::Decimal),
    ("日付", CheckKind::Date),
    ("時刻", CheckKind::Time),
    ("文字数", CheckKind::Length),
    ("数式", CheckKind::Formula),
];

pub const SEVERITIES: [(&str, Severity); 3] =
    [("止める", Severity::Stop), ("確かめる", Severity::Warning), ("知らせる", Severity::Info)];

/// 入力規則のポップアップ。
#[derive(Clone, Debug, PartialEq)]
pub struct CheckPanel {
    pub doc_id: u64,
    pub sheet: usize,
    pub kind: CheckKind,
    pub op: Compare,
    pub allow_blank: bool,
    pub severity: Severity,
    /// 選んだ範囲に、すでに規則がある。
    pub exists: bool,
    /// 画面に出さない題を、書き直しても残す。
    titles: [String; 2],
    pub error: Option<String>,
}

impl CheckPanel {
    fn load(book: &Book, doc_id: u64, sheet: usize, area: Area) -> (Self, [String; FIELDS]) {
        let mut panel = Self {
            doc_id,
            sheet,
            kind: CheckKind::List,
            op: Compare::Between,
            allow_blank: true,
            severity: Severity::Stop,
            exists: false,
            titles: Default::default(),
            error: None,
        };
        let mut fields = <[String; FIELDS]>::default();
        fields[AREA] = area.to_string();
        let Some(entry) = book.validations(sheet).entry_at(area.first) else {
            return (panel, fields);
        };
        let rule = &entry.rule;
        panel.exists = true;
        // 1つのセルだけを選んでいれば、同じ規則の範囲をまとめて直せるようにする。
        if area.first == area.last && entry.areas.len() == 1 {
            fields[AREA] = entry.areas[0].to_string();
        }
        panel.allow_blank = rule.allow_blank;
        panel.severity = rule.severity;
        for (index, (field, message)) in
            [(PROMPT, &rule.prompt), (ERROR, &rule.error)].into_iter().enumerate()
        {
            if let Some(message) = message {
                panel.titles[index].clone_from(&message.title);
                fields[field].clone_from(&message.body);
            }
        }
        let mut set = |op: Compare, first: String, second: Option<String>| {
            panel.op = op;
            fields[FIRST] = first;
            fields[SECOND] = second.unwrap_or_default();
        };
        let shown =
            |code: &'static str| move |n: f64| format::display(&Value::Number(n), Some(code));
        panel.kind = match &rule.kind {
            Kind::List(source) => {
                fields[FIRST] = list_text(source);
                CheckKind::List
            }
            Kind::Integer { op, first, second } => {
                set(*op, first.to_string(), second.map(|n| n.to_string()));
                CheckKind::Integer
            }
            Kind::Decimal { op, first, second } => {
                set(*op, format::plain(*first), second.map(format::plain));
                CheckKind::Decimal
            }
            Kind::Date { op, first, second } => {
                let shown = shown("yyyy/m/d");
                set(*op, shown(*first), second.map(shown));
                CheckKind::Date
            }
            Kind::Time { op, first, second } => {
                let shown = shown("h:mm:ss");
                set(*op, shown(*first), second.map(shown));
                CheckKind::Time
            }
            Kind::TextLength { op, first, second } => {
                set(*op, first.to_string(), second.map(|n| n.to_string()));
                CheckKind::Length
            }
            Kind::Formula(text) => {
                fields[FIRST] = with_equals(text);
                CheckKind::Formula
            }
        };
        (panel, fields)
    }

    /// 今の規則で使う入力欄を、上から順に。
    pub fn shown_fields(&self) -> Vec<usize> {
        let mut fields = vec![AREA, FIRST];
        if self.has_second() {
            fields.push(SECOND);
        }
        fields.extend([ERROR, PROMPT]);
        fields
    }

    pub fn compares(&self) -> bool {
        !matches!(self.kind, CheckKind::List | CheckKind::Formula)
    }

    pub fn has_second(&self) -> bool {
        self.compares() && needs_second(self.op)
    }

    fn build(
        &self,
        fields: &[String; FIELDS],
        sheets: &[String],
    ) -> Result<(Area, validation::Rule), String> {
        let area = match parse_areas(&fields[AREA])?.as_slice() {
            [area] => *area,
            _ => return Err("範囲は1つだけ入れてください".to_owned()),
        };
        let op = self.op;
        let (one, two) =
            if self.has_second() { ("最小値", "最大値") } else { ("値", "値") };
        let numbers = || -> Result<(f64, Option<f64>), String> {
            let first = number(&fields[FIRST], one)?;
            let second = if self.has_second() { Some(number(&fields[SECOND], two)?) } else { None };
            if second.is_some_and(|second| second < first) {
                return Err("最大値は、最小値以上にしてください".to_owned());
            }
            Ok((first, second))
        };
        let whole = |n: f64| -> Result<i64, String> {
            if n.fract() != 0. || n.abs() > 9e15 {
                return Err("整数で入れてください".to_owned());
            }
            Ok(n as i64)
        };
        let kind = match self.kind {
            CheckKind::List => Kind::List(parse_list(&fields[FIRST], sheets)?),
            CheckKind::Formula => Kind::Formula(formula(&fields[FIRST])?),
            CheckKind::Integer => {
                let (first, second) = numbers()?;
                Kind::Integer { op, first: whole(first)?, second: second.map(whole).transpose()? }
            }
            CheckKind::Decimal => {
                let (first, second) = numbers()?;
                Kind::Decimal { op, first, second }
            }
            CheckKind::Date => {
                let (first, second) = numbers()?;
                Kind::Date { op, first, second }
            }
            CheckKind::Time => {
                let (first, second) = numbers()?;
                if [Some(first), second].into_iter().flatten().any(|n| !(0. ..1.).contains(&n)) {
                    return Err("時刻は 9:30 のように入れてください".to_owned());
                }
                Kind::Time { op, first, second }
            }
            CheckKind::Length => {
                let (first, second) = numbers()?;
                let count = |n: f64| {
                    whole(n)?.try_into().map_err(|_| "0 以上の整数で入れてください".to_owned())
                };
                Kind::TextLength {
                    op,
                    first: count(first)?,
                    second: second.map(count).transpose()?,
                }
            }
        };
        let message = |index: usize, field: usize| {
            let (title, body) = (self.titles[index].clone(), fields[field].trim().to_owned());
            (!title.is_empty() || !body.is_empty()).then_some(Message { title, body })
        };
        let rule = validation::Rule {
            kind,
            allow_blank: self.allow_blank,
            prompt: message(0, PROMPT),
            error: message(1, ERROR),
            severity: self.severity,
        };
        Ok((area, rule))
    }
}

fn list_text(source: &ListSource) -> String {
    match source {
        ListSource::Inline(items) => items.join(", "),
        ListSource::Range { sheet, area } => match sheet {
            Some(name) => format!("={}!{area}", refs::quote_sheet(name)),
            None => format!("={area}"),
        },
        ListSource::Invalid => String::new(),
    }
}

/// 「はい, いいえ」か「=A1:A5」「=一覧!A1:A5」を読む。
fn parse_list(text: &str, sheets: &[String]) -> Result<ListSource, String> {
    let text = text.trim();
    if let Some(reference) = text.strip_prefix('=') {
        let mut found = None;
        let mut wrong = None;
        let rest = refs::rewrite(reference.trim(), |part| {
            let shape = part
                .shape
                .filter(|_| found.is_none() && !part.external && part.last_sheet.is_none());
            if let Some(name) = &part.sheet
                && !sheets.iter().any(|sheet| sheet.to_lowercase() == name.to_lowercase())
            {
                wrong = Some(format!("「{name}」というシートはありません"));
            }
            found = shape.map(|shape| ListSource::Range {
                sheet: part.sheet.as_deref().map(str::to_owned),
                area: Area::from(shape),
            });
            Some(String::new())
        });
        return match (found, wrong) {
            (_, Some(wrong)) => Err(wrong),
            (Some(found), None) if rest.trim().is_empty() => Ok(found),
            _ => Err("候補の範囲は =A1:A5 のように入れてください".to_owned()),
        };
    }
    let items: Vec<String> = text
        .split([',', '、', '，'])
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect();
    if items.is_empty() {
        return Err("候補を、コンマで区切って入れてください".to_owned());
    }
    Ok(ListSource::Inline(items))
}

/// 入力を断るか、確かめるときの内容。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub message: String,
    /// もう一度確定すれば、そのまま入れてよい。
    pub can_continue: bool,
}

/// 打ち込んだ文字を、入力規則と照らしてから入れる。
/// `accepted` は、確かめたうえで続けると答えたとき。`Ok` の中身は、知らせること。
pub fn enter_text(
    book: &mut Book,
    sheet: usize,
    at: Pos,
    text: &str,
    accepted: bool,
) -> Result<Option<String>, Refusal> {
    let mut info = None;
    let mut cell = book.read_input(sheet, at, text);
    if let Some(entry) = book.validations(sheet).entry_at(at) {
        // 日付や時刻と決めてあるセルでは、打った文字をそのとおりに読む。
        if matches!(entry.rule.kind, Kind::Date { .. } | Kind::Time { .. })
            && matches!(cell.content, Content::Text(_))
            && let Input::Number { value, format } = interpret(text, ColumnKind::Date)
        {
            cell.content = Content::Number(value);
            cell.format = cell.format.or(format.map(Into::into));
        }
        let value = match &cell.content {
            Content::Empty => Value::Empty,
            Content::Number(n) => Value::Number(*n),
            Content::Text(text) => Value::Text(text.clone()),
            Content::Bool(on) => Value::Bool(*on),
            Content::Error(kind) => Value::Error(*kind),
            Content::Formula(text) => BookSource::new(book, sheet).eval_formula(text, at),
            Content::Kept(_) => Value::Empty,
        };
        let source = BookSource::with_pending(book, sheet, at, &value);
        if let Outcome::Reject(reason) = book.validations(sheet).check(at, &cell, &value, &source) {
            let message = if reason.title.is_empty() {
                reason.message
            } else {
                format!("{}：{}", reason.title, reason.message)
            };
            match reason.severity {
                Severity::Stop => return Err(Refusal { message, can_continue: false }),
                Severity::Warning if !accepted => {
                    let message =
                        format!("{message}\nこのまま入れるときは、もう一度確定してください");
                    return Err(Refusal { message, can_continue: true });
                }
                Severity::Warning => {}
                Severity::Info => info = Some(message),
            }
        }
    }
    book.enter_cells(sheet, "入力", vec![(at, cell)])
        .map(|()| info)
        .map_err(|error| Refusal { message: error.to_string(), can_continue: false })
}

/// 候補の一覧。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggest {
    pub kind: SuggestKind,
    pub items: Vec<String>,
    /// 各行の右側に薄く出す説明（関数なら1行の説明、推測なら計算結果）。一覧では空。
    pub notes: Vec<String>,
    /// 先頭からいくつが推測した完成済みの数式か。
    pub guesses: usize,
    pub selected: usize,
    /// 上下の矢印で候補を選んだか。文字を打ち直すと偽に戻る。
    pub picked: bool,
}

impl Suggest {
    /// `index` 番目（省くと選択中）が、推測した完成済みの数式か。
    pub fn is_guess(&self, index: Option<usize>) -> bool {
        index.unwrap_or(self.selected) < self.guesses
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuggestKind {
    /// 入力規則の一覧。
    List(Pos),
    /// 数式の中の関数名と、付けた名前。`start` から `end` は、打ちかけの文字の場所。
    /// 名前は、推測した数式の後の `names` 個で、「(」を付けない。
    Function { start: usize, end: usize, names: usize },
}

/// 推測した数式と、列や見出しに合わせて整えた結果の表示。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedGuess {
    pub formula: String,
    pub display: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GuessKey {
    doc_id: u64,
    sheet: usize,
    cell: Pos,
    revision: u64,
}

/// 推測した数式の控え。セルと Book の版が同じ間は再計算しない。
#[derive(Clone, Debug, Default)]
pub struct GuessCache {
    key: Option<GuessKey>,
    items: Vec<CachedGuess>,
}

/// カーソルが入っている関数呼び出しと、いま打っている引数の番号（0 から）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveCall {
    pub name: String,
    pub argument: usize,
}

/// 文字列（`"..."`）やシート名（`'...'`）の途中で終わっているか。
fn inside_quotes(before: &str) -> bool {
    let mut in_string = false;
    let mut in_sheet = false;
    let mut chars = before.chars().peekable();
    while let Some(c) = chars.next() {
        if in_string {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                } else {
                    in_string = false;
                }
            }
        } else if in_sheet {
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                } else {
                    in_sheet = false;
                }
            }
        } else if c == '"' {
            in_string = true;
        } else if c == '\'' {
            in_sheet = true;
        }
    }
    in_string || in_sheet
}

fn preceding_function_name(before_paren: &str) -> Option<&str> {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '_';
    let start = before_paren
        .rfind(|c| !is_part(c))
        .map_or(0, |at| at + before_paren[at..].chars().next().map_or(1, char::len_utf8));
    let name = &before_paren[start..];
    let first = name.chars().next()?;
    if !first.is_ascii_alphabetic() && first != '_' {
        return None;
    }
    if let Some(prev) = before_paren[..start].chars().next_back()
        && matches!(prev, '!' | '$' | '\'')
    {
        return None;
    }
    Some(name)
}

/// 数式の中で、`cursor`（バイト位置）が入っている一番内側の関数呼び出しと引数番号を調べる。
/// 文字列の中の `,`・`(`、シート名の `'`、`{}` の中の `,` は数えない。
pub fn active_call(text: &str, cursor: usize) -> Option<ActiveCall> {
    let before = text.get(..cursor)?;
    if !before.starts_with('=') {
        return None;
    }
    enum Frame {
        Call { name: String, arg: usize },
        Group,
    }
    let mut stack: Vec<Frame> = Vec::new();
    let mut in_string = false;
    let mut in_sheet = false;
    let mut brace_depth = 0usize;
    let mut chars = before.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if in_string {
            if c == '"' {
                if chars.peek().is_some_and(|&(_, next)| next == '"') {
                    chars.next();
                } else {
                    in_string = false;
                }
            }
            continue;
        }
        if in_sheet {
            if c == '\'' {
                if chars.peek().is_some_and(|&(_, next)| next == '\'') {
                    chars.next();
                } else {
                    in_sheet = false;
                }
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '\'' => in_sheet = true,
            '{' => brace_depth = brace_depth.saturating_add(1),
            '}' => brace_depth = brace_depth.saturating_sub(1),
            '(' if brace_depth == 0 => {
                if let Some(name) = preceding_function_name(&before[..index]) {
                    stack.push(Frame::Call { name: name.to_owned(), arg: 0 });
                } else {
                    stack.push(Frame::Group);
                }
            }
            ')' if brace_depth == 0 => {
                stack.pop();
            }
            ',' if brace_depth == 0 => {
                if let Some(Frame::Call { arg, .. }) = stack.last_mut() {
                    *arg = arg.saturating_add(1);
                }
            }
            _ => {}
        }
    }
    stack.into_iter().rev().find_map(|frame| match frame {
        Frame::Call { name, arg } => Some(ActiveCall { name, argument: arg }),
        Frame::Group => None,
    })
}

fn non_general_format(book: &Book, sheet: usize, at: Pos) -> Option<String> {
    book.cell(sheet, at).format.as_deref().filter(|fmt| !format::is_general(fmt)).map(str::to_owned)
}

fn is_percent_heading(text: &str) -> bool {
    const WORDS: [&str; 9] =
        ["割合", "構成比", "前年比", "増減率", "達成率", "比率", "率", "%", "％"];
    WORDS.iter().any(|word| text.contains(word))
}

fn heading_texts(book: &Book, sheet: usize, at: Pos) -> Vec<String> {
    let mut found = Vec::new();
    if at.column > 1 {
        for col in (at.column.saturating_sub(20).max(1)..at.column).rev() {
            if let Value::Text(text) = book.value(sheet, Pos::new(at.row, col))
                && !text.trim().is_empty()
            {
                found.push(text);
                break;
            }
        }
    }
    if at.row > 1 {
        for row in (at.row.saturating_sub(200).max(1)..at.row).rev() {
            if let Value::Text(text) = book.value(sheet, Pos::new(row, at.column))
                && !text.trim().is_empty()
            {
                found.push(text);
                break;
            }
        }
    }
    found
}

fn guess_display_format(book: &Book, sheet: usize, at: Pos, formula: &str) -> Option<String> {
    if let Some(fmt) = non_general_format(book, sheet, at) {
        return Some(fmt);
    }
    let upper = formula.trim_start_matches('=').trim_start().to_ascii_uppercase();
    if upper.starts_with("COUNT") {
        return None;
    }
    if at.row > 1 {
        for row in (at.row.saturating_sub(20).max(1)..at.row).rev() {
            let pos = Pos::new(row, at.column);
            if let Some(fmt) = non_general_format(book, sheet, pos) {
                return Some(fmt);
            }
            if matches!(book.value(sheet, pos), Value::Text(_)) {
                break;
            }
        }
    }
    if heading_texts(book, sheet, at).iter().any(|text| is_percent_heading(text)) {
        return Some("0.0%".to_owned());
    }
    if at.column > 1 {
        for col in (at.column.saturating_sub(20).max(1)..at.column).rev() {
            let pos = Pos::new(at.row, col);
            if let Some(fmt) = non_general_format(book, sheet, pos) {
                return Some(fmt);
            }
            if matches!(book.value(sheet, pos), Value::Text(_)) {
                break;
            }
        }
    }
    None
}

/// 推測した数式の結果を、セル・列・見出しに合う表示形式で文字にする。
pub fn format_guess_value(book: &Book, sheet: usize, at: Pos, guess: &Guess) -> String {
    let fmt = guess_display_format(book, sheet, at, &guess.formula);
    format::display(&guess.value, fmt.as_deref())
}

/// 数式の中で、カーソルの直前にある打ちかけの関数名（日本語の検索語も含む）。
fn function_word(text: &str, cursor: usize) -> Option<std::ops::Range<usize>> {
    let before = text.get(..cursor)?;
    if !text.starts_with('=') || inside_quotes(before) {
        return None;
    }
    let is_part = |c: char| {
        c.is_ascii_alphanumeric() || c == '.' || c == '_' || (!c.is_ascii() && c.is_alphabetic())
    };
    let start = before
        .rfind(|c| !is_part(c))
        .map_or(0, |at| at + before[at..].chars().next().map_or(1, char::len_utf8));
    let previous = before[..start].chars().next_back()?;
    let inside = text[cursor..].chars().next().is_some_and(|c| is_part(c) || c == '(');
    let starts = before[start..].starts_with(char::is_alphabetic);
    (starts && !inside && !matches!(previous, '!' | '$' | '\'') && previous.is_ascii())
        .then_some(start..cursor)
}

impl WorkspaceState {
    fn load_fields(&mut self, fields: [String; FIELDS]) {
        self.fields = fields;
        self.fields_loaded = true;
    }

    /// ポップアップの入力欄が変わった。
    pub fn change_field(&mut self, index: usize, text: String) {
        self.fields[index] = text;
        if let Some(panel) = &mut self.condition_panel {
            panel.error = None;
        }
        if let Some(panel) = &mut self.check_panel {
            panel.error = None;
        }
        self.chart_error = None;
    }

    /// 細かい設定を出したシートから離れたら、閉じる。閉じたものを返す。
    pub fn close_stale_panels(&mut self) -> Option<SidePanel> {
        let mut moved = false;
        let here = (self.doc().id, self.doc().active_sheet);
        if self.home != here {
            self.home = here;
            moved = true;
            self.selected_chart = None;
            self.chart_preview = None;
            self.selected_figure = None;
            self.figure_preview = None;
            self.suggest = None;
        }
        let stale = match self.side_panel {
            Some(SidePanel::Conditions) => {
                self.condition_panel.as_ref().is_none_or(|p| (p.doc_id, p.sheet) != here)
            }
            Some(SidePanel::Validation) => {
                self.check_panel.as_ref().is_none_or(|p| (p.doc_id, p.sheet) != here)
            }
            // 元に戻して消えたグラフも含む。保存中は判断しない。
            Some(SidePanel::Chart) => self
                .doc()
                .read_book(|b| self.selected_chart.is_none_or(|id| b.chart(id).is_none()))
                .unwrap_or(false),
            Some(SidePanel::Csv) => self.csv_panel.as_ref().is_none_or(|p| p.doc_id != here.0),
            // どちらも、範囲と列を前のシートから取っている。
            Some(SidePanel::Sort | SidePanel::Filter) => moved,
            _ => false,
        };
        if stale { self.side_panel.take() } else { None }
    }

    // ---- 条件付き書式 ----

    pub fn open_conditions(&mut self) -> Result<(), EditError> {
        self.commit_before_action()?;
        self.condition_panel = Some(ConditionPanel {
            doc_id: self.doc().id,
            sheet: self.doc().active_sheet,
            edit: None,
            error: None,
        });
        self.side_panel = Some(SidePanel::Conditions);
        // まだ1つもなければ、すぐに作り始められるようにする。
        if self.condition_rules().is_empty() {
            self.edit_condition(None);
        }
        Ok(())
    }

    pub fn condition_rules(&self) -> Vec<Rule> {
        let sheet = self.doc().active_sheet;
        self.doc().read_book(|b| b.conditions(sheet).to_vec()).unwrap_or_default()
    }

    /// ルールを直し始める。`None` なら、選んでいる範囲に新しく作る。
    pub fn edit_condition(&mut self, index: Option<usize>) {
        let rules = self.condition_rules();
        let loaded = match index {
            Some(index) => rules.get(index).map(|rule| CondEdit::from_rule(index, rule)),
            None => {
                let mut fields = <[String; FIELDS]>::default();
                fields[AREA] = self.selection_area().to_string();
                let last = rules.iter().map(|rule| rule.priority).max().unwrap_or(0);
                Some((CondEdit::new(last.saturating_add(1)), fields))
            }
        };
        if let (Some((edit, fields)), Some(panel)) = (loaded, &mut self.condition_panel) {
            panel.edit = Some(edit);
            panel.error = None;
            self.load_fields(fields);
        }
    }

    pub fn apply_condition(&mut self) -> Result<(), String> {
        let Some(panel) = &self.condition_panel else { return Ok(()) };
        let Some(edit) = &panel.edit else { return Ok(()) };
        let (sheet, index) = (panel.sheet, edit.index);
        let before = edit.before.clone();
        let done = edit.build(&self.fields).and_then(|rule| {
            self.commit_before_action().map_err(|e| e.to_string())?;
            if let Some(index) = index
                && self.condition_rules().get(index) != before.as_ref()
            {
                return Err("このルールは変わりました。一覧から選び直してください".to_owned());
            }
            self.doc_mut()
                .write_book(|b| match index {
                    Some(index) => b.update_condition(sheet, index, rule),
                    None => b.add_condition(sheet, rule).map(|_| ()),
                })
                .ok_or_else(|| "保存中のため変更できません".to_owned())?
                .map_err(|e| e.to_string())
        });
        if let Some(panel) = &mut self.condition_panel {
            panel.error = done.as_ref().err().cloned();
            if done.is_ok() {
                panel.edit = None;
            }
        }
        done
    }

    pub fn remove_condition(&mut self, index: usize) -> Result<(), EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        self.doc_mut()
            .write_book(|b| b.remove_condition(sheet, index).map(|_| ()))
            .unwrap_or_else(|| Err(EditError::Engine("保存中のため変更できません".to_owned())))
    }

    // ---- 入力規則 ----

    pub fn open_validation(&mut self) -> Result<(), EditError> {
        self.commit_before_action()?;
        let (doc_id, sheet, area) = (self.doc().id, self.doc().active_sheet, self.selection_area());
        let loaded = self
            .doc()
            .read_book(|b| CheckPanel::load(b, doc_id, sheet, area))
            .ok_or_else(|| EditError::Engine("保存中のため変更できません".to_owned()))?;
        self.check_panel = Some(loaded.0);
        self.load_fields(loaded.1);
        self.side_panel = Some(SidePanel::Validation);
        Ok(())
    }

    pub fn apply_validation(&mut self) -> Result<(), String> {
        let Some(panel) = self.check_panel.clone() else { return Ok(()) };
        let busy = || "保存中のため変更できません".to_owned();
        let done = self
            .doc()
            .read_book(|b| b.sheet_names().map(str::to_owned).collect::<Vec<_>>())
            .ok_or_else(busy)
            .and_then(|sheets| panel.build(&self.fields, &sheets))
            .and_then(|(area, rule)| {
                self.commit_before_action().map_err(|e| e.to_string())?;
                self.doc_mut()
                    .write_book(|b| b.set_validation(panel.sheet, area, rule))
                    .ok_or_else(busy)?
                    .map_err(|e| e.to_string())
            });
        if done.is_ok() {
            self.side_panel = None;
        } else if let Some(panel) = &mut self.check_panel {
            panel.error = done.as_ref().err().cloned();
        }
        done
    }

    /// 入力欄の範囲から、入力規則を外す。
    pub fn remove_validation(&mut self) -> Result<(), String> {
        let areas = parse_areas(&self.fields[AREA])?;
        self.commit_before_action().map_err(|e| e.to_string())?;
        let sheet = self.doc().active_sheet;
        for area in areas {
            self.doc_mut()
                .write_book(|b| b.clear_validation(sheet, area))
                .ok_or_else(|| "保存中のため変更できません".to_owned())?
                .map_err(|e| e.to_string())?;
        }
        self.side_panel = None;
        Ok(())
    }

    /// 選んでいるセルに、選べる候補があるか。
    pub fn active_has_list(&self) -> bool {
        let (sheet, at) = (self.doc().active_sheet, self.active_cell());
        self.doc()
            .read_book(|b| {
                let rule = b.validations(sheet).get(at);
                rule.is_some_and(|rule| matches!(rule.kind, Kind::List(_)))
            })
            .unwrap_or(false)
    }

    /// 選んでいるセルの、入力の案内。
    pub fn active_prompt(&self) -> Option<Message> {
        let (sheet, at) = (self.doc().active_sheet, self.active_cell());
        self.doc().read_book(|b| b.validations(sheet).get(at)?.prompt.clone()).flatten()
    }

    /// 入力規則の候補を出す。出せるものがなければ `false`。
    pub fn open_list(&mut self) -> bool {
        if self.commit_before_action().is_err() {
            return false;
        }
        let (sheet, at) = (self.doc().active_sheet, self.active_cell());
        let found = self.doc().read_book(|b| {
            let Some(Kind::List(source)) = b.validations(sheet).get(at).map(|rule| &rule.kind)
            else {
                return None;
            };
            let items = validation::candidates(source, &BookSource::new(b, sheet), LIST_LIMIT);
            Some((items, b.value(sheet, at)))
        });
        let Some((items, now)) = found.flatten().filter(|(items, _)| !items.is_empty()) else {
            return false;
        };
        let now = format::display(&now, None);
        let selected = items.iter().position(|item| *item == now).unwrap_or(0);
        self.suggest = Some(Suggest {
            kind: SuggestKind::List(at),
            items,
            notes: Vec::new(),
            guesses: 0,
            selected,
            picked: false,
        });
        true
    }

    /// セル `cell` に対する推測した数式。セルと Book の版が変わったときだけ計算し直す。
    pub fn guesses_for(&self, cell: Pos) -> Vec<CachedGuess> {
        let doc = self.doc();
        let key = GuessKey {
            doc_id: doc.id,
            sheet: doc.active_sheet,
            cell,
            revision: doc.current_revision(),
        };
        let mut cache = self.guess_cache.borrow_mut();
        if cache.key == Some(key) {
            return cache.items.clone();
        }
        let Some(items) = doc.read_book(|book| {
            suggest::guess(book, key.sheet, cell)
                .into_iter()
                .map(|guess| {
                    let display = format_guess_value(book, key.sheet, cell, &guess);
                    CachedGuess { formula: guess.formula, display }
                })
                .collect::<Vec<_>>()
        }) else {
            return Vec::new();
        };
        cache.key = Some(key);
        cache.items = items.clone();
        items
    }

    /// 推測した数式と、打ちかけの関数名に合う候補を出す。
    pub fn update_functions(&mut self, text: &str, cursor: usize) {
        if !text.starts_with('=') || text.get(..cursor).is_none() {
            self.suggest = None;
            return;
        }
        let cell = self.editing.as_ref().map_or_else(|| self.active_cell(), |e| e.cell);
        // ほかのシートを見ている間も、数式のあるシートで調べる。
        let sheet = self.editing.as_ref().map_or_else(|| self.doc().active_sheet, |e| e.sheet);
        let mut items = Vec::new();
        let mut notes = Vec::new();

        if cursor == text.len() && !text.contains('(') && !self.is_peeking() {
            for guess in self.guesses_for(cell) {
                if guess.formula.len() > text.len()
                    && guess.formula.is_char_boundary(text.len())
                    && guess.formula[..text.len()].eq_ignore_ascii_case(text)
                {
                    items.push(guess.formula);
                    notes.push(guess.display);
                }
            }
        }
        let guesses = items.len();
        let mut names = 0;

        let word = function_word(text, cursor);
        if let Some(word) = &word {
            let typed = &text[word.clone()];
            let start = typed.to_lowercase();
            let known = self.doc().read_book(Book::name_list).unwrap_or_default();
            for name in known {
                // 打ち終えた名前と、このシートで使えない名前は出さない。
                let lower = name.name.to_lowercase();
                let usable = name.scope.is_none_or(|scope| scope == sheet);
                if usable && lower.starts_with(&start) && lower != start && names < FUNCTION_LIMIT {
                    items.push(name.name);
                    notes.push(name.refers);
                    names += 1;
                }
            }
            let found = self
                .doc()
                .read_book(|b| suggest::functions(b, sheet, cell, typed, FUNCTION_LIMIT))
                .unwrap_or_else(|| functions::starting_with(typed, FUNCTION_LIMIT));
            let only =
                guesses + names == 0 && found.len() == 1 && found[0].eq_ignore_ascii_case(typed);
            if !only {
                for name in found {
                    items.push(name.to_owned());
                    notes.push(help::find(name).map_or("", |h| h.summary).to_owned());
                }
            }
        }

        if items.is_empty() {
            self.suggest = None;
            return;
        }
        let (start, end) = word.map_or((cursor, cursor), |range| (range.start, range.end));
        self.suggest = Some(Suggest {
            kind: SuggestKind::Function { start, end, names },
            items,
            notes,
            guesses,
            selected: 0,
            picked: false,
        });
    }

    /// 候補を出していれば、選ぶものを動かす。
    pub fn move_suggest(&mut self, delta: isize) -> bool {
        let Some(suggest) = &mut self.suggest else { return false };
        let last = suggest.items.len().saturating_sub(1);
        suggest.selected = suggest.selected.saturating_add_signed(delta).min(last);
        suggest.picked = true;
        true
    }

    /// 候補の一覧で選んだものをセルに入れる。出していなければ `false`。
    pub fn accept_list(&mut self, index: Option<usize>) -> bool {
        let Some(Suggest { kind: SuggestKind::List(at), items, selected, .. }) =
            self.suggest.clone()
        else {
            return false;
        };
        self.suggest = None;
        let Some(text) = items.get(index.unwrap_or(selected)) else { return false };
        let sheet = self.doc().active_sheet;
        match self.doc_mut().write_book(|b| enter_text(b, sheet, at, text, true)) {
            Some(Ok(_)) => self.clear_notice(),
            Some(Err(refusal)) => self.set_error(refusal.message),
            None => self.set_error("保存中のため変更できません"),
        }
        true
    }

    /// 選んだ関数名（または推測した数式）を入れた後の、数式全体とカーソルの場所。
    pub fn complete_function(&mut self, index: Option<usize>) -> Option<(String, usize)> {
        let Some(Suggest {
            kind: SuggestKind::Function { start, end, names },
            items,
            guesses,
            selected,
            ..
        }) = self.suggest.clone()
        else {
            return None;
        };
        self.suggest = None;
        let edit = self.editing.as_ref()?;
        let chosen = index.unwrap_or(selected);
        let item = items.get(chosen)?;
        if chosen < guesses {
            return Some((item.clone(), item.len()));
        }
        let mut text = edit.text.clone();
        text.get(start..end)?;
        let open = if chosen < guesses + names { "" } else { "(" };
        text.replace_range(start..end, &format!("{item}{open}"));
        Some((text, start + item.len() + open.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::state::{EditKey, EditKeyOutcome};
    use rust_crisp_sheet_core::Axis;

    fn area(text: &str) -> Area {
        Area::parse(text).unwrap()
    }

    fn select(ws: &mut WorkspaceState, text: &str) {
        let area = area(text);
        ws.select_cell(area.first, false);
        ws.select_cell(area.last, true);
    }

    fn type_in(ws: &mut WorkspaceState, at: &str, text: &str) -> EditKeyOutcome {
        select(ws, at);
        ws.on_input_changed(text.to_owned(), false, false);
        ws.handle_edit_key(EditKey::Enter { shift: false })
    }

    #[test]
    fn condition_rule_is_added_edited_and_undone() {
        let mut ws = WorkspaceState::new();
        select(&mut ws, "B2:B5");
        ws.open_conditions().unwrap();
        assert_eq!(ws.fields[AREA], "B2:B5");
        // 値がなければ、作らずに知らせる。
        assert!(ws.apply_condition().is_err());
        assert!(ws.condition_panel.as_ref().unwrap().error.is_some());
        ws.fields[FIRST] = "1,000".to_owned();
        ws.apply_condition().unwrap();
        let rules = ws.condition_rules();
        assert_eq!(describe(&rules[0]), "1000 より大きい");
        assert_eq!(rules[0].areas, [area("B2:B5")]);

        ws.edit_condition(Some(0));
        let edit = ws.condition_panel.as_mut().unwrap().edit.as_mut().unwrap();
        edit.op = Compare::Between;
        ws.fields[SECOND] = "2000".to_owned();
        ws.apply_condition().unwrap();
        assert_eq!(describe(&ws.condition_rules()[0]), "1000 から 2000 の範囲内");
        ws.undo().unwrap();
        assert_eq!(describe(&ws.condition_rules()[0]), "1000 より大きい");
        ws.remove_condition(0).unwrap();
        assert!(ws.condition_rules().is_empty());
    }

    #[test]
    fn a_rule_changed_by_undo_is_not_overwritten() {
        let mut ws = WorkspaceState::new();
        ws.open_conditions().unwrap();
        ws.fields[FIRST] = "5".into();
        ws.apply_condition().unwrap();
        ws.edit_condition(Some(0));
        ws.fields[FIRST] = "6".into();
        ws.undo().unwrap();
        assert!(ws.apply_condition().is_err());
        assert!(ws.condition_rules().is_empty());
    }

    #[test]
    fn every_kind_survives_opening_and_applying() {
        let mut ws = WorkspaceState::new();
        for (_, kind) in COND_KINDS {
            ws.open_conditions().unwrap();
            ws.edit_condition(None);
            ws.condition_panel.as_mut().unwrap().edit.as_mut().unwrap().kind = kind;
            ws.fields[FIRST] = "5".to_owned();
            ws.apply_condition().unwrap();
        }
        let rules = ws.condition_rules();
        assert_eq!(rules.len(), COND_KINDS.len());
        for index in 0..rules.len() {
            ws.edit_condition(Some(index));
            ws.apply_condition().unwrap();
        }
        assert_eq!(ws.condition_rules(), rules);
    }

    #[test]
    fn list_validation_stops_warns_and_offers_candidates() {
        let mut ws = WorkspaceState::new();
        select(&mut ws, "A1:A3");
        ws.open_validation().unwrap();
        ws.fields[FIRST] = "はい、いいえ".to_owned();
        ws.apply_validation().unwrap();
        assert_eq!(ws.side_panel, None);

        assert_eq!(type_in(&mut ws, "A1", "たぶん"), EditKeyOutcome::InvalidFormula);
        assert!(ws.is_editing());
        ws.cancel_edit();
        assert_eq!(type_in(&mut ws, "A1", "はい"), EditKeyOutcome::Committed);

        select(&mut ws, "A2");
        assert!(ws.active_has_list() && ws.open_list());
        ws.move_suggest(1);
        assert!(ws.accept_list(None));
        assert_eq!(ws.active_cell_edit_text(), "いいえ");

        // 1つのセルから開いても、同じ規則の範囲を直せる。
        ws.open_validation().unwrap();
        assert_eq!(
            (ws.fields[AREA].as_str(), ws.fields[FIRST].as_str()),
            ("A1:A3", "はい, いいえ")
        );
        ws.check_panel.as_mut().unwrap().severity = Severity::Warning;
        ws.apply_validation().unwrap();
        assert_eq!(type_in(&mut ws, "A3", "たぶん"), EditKeyOutcome::InvalidFormula);
        // 確かめたうえで、もう一度確定すれば入る。
        assert_eq!(ws.handle_edit_key(EditKey::Enter { shift: false }), EditKeyOutcome::Committed);
        select(&mut ws, "A3");
        assert_eq!(ws.active_cell_edit_text(), "たぶん");

        ws.open_validation().unwrap();
        ws.remove_validation().unwrap();
        assert!(!ws.active_has_list());
    }

    #[test]
    fn validation_reads_ranges_dates_and_formulas() {
        let sheets = ["Sheet1".to_owned(), "一覧 表".to_owned()];
        let source = parse_list("='一覧 表'!$A$1:$A$3", &sheets).unwrap();
        assert_eq!(list_text(&source), "='一覧 表'!A1:A3");
        assert!(parse_list("=ない!A1", &sheets).is_err());
        assert!(parse_list("=A1+1", &sheets).is_err());
        assert!(parse_list(" , ", &sheets).is_err());

        let mut ws = WorkspaceState::new();
        select(&mut ws, "C1");
        for (kind, first, second, good, bad) in [
            (CheckKind::Date, "2026/1/1", "2026/12/31", "2026/7/1", "2027/1/1"),
            (CheckKind::Time, "9:00", "17:30", "12:15", "18:00"),
            (CheckKind::Integer, "1", "10", "=2+3", "=5.5"),
            (CheckKind::Length, "1", "3", "abc", "abcd"),
            (CheckKind::Formula, "=C1>5", "", "6", "5"),
        ] {
            select(&mut ws, "C1");
            ws.open_validation().unwrap();
            let panel = ws.check_panel.as_mut().unwrap();
            (panel.kind, panel.op) = (kind, Compare::Between);
            ws.fields[FIRST] = first.to_owned();
            ws.fields[SECOND] = second.to_owned();
            ws.apply_validation().unwrap();
            select(&mut ws, "C1");
            ws.open_validation().unwrap();
            assert_eq!(ws.check_panel.as_ref().unwrap().kind, kind);
            ws.apply_validation().unwrap();
            assert_eq!(type_in(&mut ws, "C1", good), EditKeyOutcome::Committed, "{kind:?}");
            assert_eq!(type_in(&mut ws, "C1", bad), EditKeyOutcome::InvalidFormula, "{kind:?}");
            ws.cancel_edit();
        }
    }

    #[test]
    fn functions_are_suggested_only_while_typing_a_name() {
        let word = |text: &str| function_word(text, text.len()).map(|r| text[r].to_owned());
        assert_eq!(word("=su").as_deref(), Some("su"));
        assert_eq!(word("=1+SUM(av").as_deref(), Some("av"));
        assert_eq!(word("=IF(A1=\"su"), None);
        assert_eq!(word("=Sheet1!su"), None);
        assert_eq!(word("su"), None);
        assert_eq!(word("=12"), None);
        assert_eq!(word("="), None);

        let mut ws = WorkspaceState::new();
        ws.on_input_changed("=1+su".to_owned(), false, false);
        ws.update_functions("=1+su", 5);
        let names = &ws.suggest.as_ref().unwrap().items;
        let sum = names.iter().position(|name| name == "SUM").unwrap();
        assert_eq!(ws.complete_function(Some(sum)), Some(("=1+SUM(".to_owned(), 7)));
        assert_eq!(ws.suggest, None);
    }

    #[test]
    fn active_call_tracks_nesting_quotes_sheets_and_arrays() {
        let call = |text: &str| active_call(text, text.len());
        assert_eq!(call("SUM(A1"), None);
        assert_eq!(call("=SUM(A1:A3)"), None);
        assert_eq!(call("=SUMIF("), Some(ActiveCall { name: "SUMIF".to_owned(), argument: 0 }));
        assert_eq!(
            call("=SUMIF(A1:A5, \">10\""),
            Some(ActiveCall { name: "SUMIF".to_owned(), argument: 1 })
        );
        // 文字列の中の「,」「(」と、エスケープした「""」は数えない。
        assert_eq!(
            call("=SUMIF(A1:A5, \"a, (b) \"\"c,d\"\"\", B1:B5"),
            Some(ActiveCall { name: "SUMIF".to_owned(), argument: 2 })
        );
        assert_eq!(
            call("=SUMIF(A1:A5, \"未閉じ, (x"),
            Some(ActiveCall { name: "SUMIF".to_owned(), argument: 1 })
        );
        // シート名の中の「,」「(」「''」は数えない。
        assert_eq!(
            call("=SUM('売上, (2026)''s'!A1:A5, B1"),
            Some(ActiveCall { name: "SUM".to_owned(), argument: 1 })
        );
        assert_eq!(
            call("=SUM('売上, (2026"),
            Some(ActiveCall { name: "SUM".to_owned(), argument: 0 })
        );
        // 配列定数 `{}` の中の「,」は数えない。
        assert_eq!(
            call("=INDEX({1,2;3,4}, 2, 1"),
            Some(ActiveCall { name: "INDEX".to_owned(), argument: 2 })
        );
        assert_eq!(call("=INDEX({1,2"), Some(ActiveCall { name: "INDEX".to_owned(), argument: 0 }));
        // 入れ子なら一番内側を返す。括弧だけのグループは無視する。
        assert_eq!(
            call("=IF(SUM(A1:A3, B1"),
            Some(ActiveCall { name: "SUM".to_owned(), argument: 1 })
        );
        assert_eq!(
            call("=IF(SUM(A1:A3)>10, (A1+B1), \"低\""),
            Some(ActiveCall { name: "IF".to_owned(), argument: 2 })
        );
        assert_eq!(call("=SUM((A1,B1)"), Some(ActiveCall { name: "SUM".to_owned(), argument: 0 }));
        assert_eq!(call("=SUM((A1+B1"), Some(ActiveCall { name: "SUM".to_owned(), argument: 0 }));
        // カーソルが途中にあっても正しく指す。不正なバイト位置でも落ちない。
        let formula = "=SUMIF(A1:A5, \"りんご\", B1:B5)";
        let first_comma = formula.find(',').unwrap();
        assert_eq!(
            active_call(formula, first_comma),
            Some(ActiveCall { name: "SUMIF".to_owned(), argument: 0 })
        );
        assert_eq!(
            active_call(formula, first_comma + 1),
            Some(ActiveCall { name: "SUMIF".to_owned(), argument: 1 })
        );
        let ja_pos = formula.find("りんご").unwrap();
        assert_eq!(active_call(formula, ja_pos + 1), None);
        assert_eq!(active_call(formula, formula.len() + 10), None);
    }

    #[test]
    fn japanese_word_and_picked_flag_and_guess_completion() {
        let word = |text: &str| function_word(text, text.len()).map(|r| text[r].to_owned());
        assert_eq!(word("=合計").as_deref(), Some("合計"));
        assert_eq!(word("=1+条件").as_deref(), Some("条件"));
        assert_eq!(word("='売上 合計"), None);

        let mut ws = WorkspaceState::new();
        ws.on_input_changed("=su".to_owned(), false, false);
        ws.update_functions("=su", 3);
        assert!(!ws.suggest.as_ref().unwrap().picked);
        ws.move_suggest(1);
        assert!(ws.suggest.as_ref().unwrap().picked);
        // 文字を打ち直すと picked が消える。
        ws.update_functions("=sum", 4);
        assert!(!ws.suggest.as_ref().unwrap().picked);

        // 推測の数式は、数式全体に置き換わる。
        ws.on_input_changed("=".to_owned(), false, false);
        ws.suggest = Some(Suggest {
            kind: SuggestKind::Function { start: 1, end: 1, names: 0 },
            items: vec!["=SUM(B1:B3)".to_owned(), "SUM".to_owned()],
            notes: vec!["60".to_owned(), "合計".to_owned()],
            guesses: 1,
            selected: 0,
            picked: true,
        });
        assert!(ws.suggest.as_ref().unwrap().is_guess(None));
        assert!(!ws.suggest.as_ref().unwrap().is_guess(Some(1)));
        assert_eq!(ws.complete_function(None), Some(("=SUM(B1:B3)".to_owned(), 11)));
    }

    #[test]
    fn guess_value_uses_column_and_heading_format() {
        let mut book = Book::new();
        let mut c1 = book.read_input(0, Pos::new(2, 2), "1000");
        c1.format = Some("¥#,##0".into());
        let mut c2 = book.read_input(0, Pos::new(3, 2), "2000");
        c2.format = Some("¥#,##0".into());
        book.set_cells(
            0,
            "入力",
            vec![
                (Pos::new(1, 2), book.read_input(0, Pos::new(1, 2), "金額")),
                (Pos::new(1, 3), book.read_input(0, Pos::new(1, 3), "構成比")),
                (Pos::new(2, 2), c1),
                (Pos::new(3, 2), c2),
                (Pos::new(4, 1), book.read_input(0, Pos::new(4, 1), "合計")),
            ],
        )
        .unwrap();

        let sum = Guess { formula: "=SUM(B2:B3)".to_owned(), value: Value::Number(3000.) };
        assert_eq!(format_guess_value(&book, 0, Pos::new(4, 2), &sum), "¥3,000");

        let count = Guess { formula: "=COUNT(B2:B3)".to_owned(), value: Value::Number(2.) };
        assert_eq!(format_guess_value(&book, 0, Pos::new(4, 2), &count), "2");

        let ratio = Guess { formula: "=B2/$B$4".to_owned(), value: Value::Number(0.25) };
        assert_eq!(format_guess_value(&book, 0, Pos::new(2, 3), &ratio), "25.0%");
    }

    #[test]
    fn arrows_skip_hidden_columns_and_hidden_lines_come_back() {
        let mut ws = WorkspaceState::new();
        select(&mut ws, "B1:C1");
        ws.set_lines_hidden(Axis::Columns, true).unwrap();
        select(&mut ws, "A1");
        ws.move_arrow(crate::grid::batch::MoveDir::Right, false, false);
        assert_eq!(ws.active_cell(), Pos::new(1, 4));
        ws.move_arrow(crate::grid::batch::MoveDir::Left, false, false);
        assert_eq!(ws.active_cell(), Pos::new(1, 1));
        select(&mut ws, "A1:D1");
        ws.set_lines_hidden(Axis::Columns, false).unwrap();
        assert!(ws.doc().sheet_view().sizes.lines.hidden_columns().is_empty());
    }
}
