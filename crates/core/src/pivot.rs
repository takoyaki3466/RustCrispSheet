//! ピボットテーブル。元の表を、行と列の見出しごとに集計して、シートのセルに書き出す。
//! 並べ方は Excel の既定（コンパクト形式）に合わせる。

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::address::{Axis, MAX_COLUMNS, MAX_ROWS, Pos};
use crate::book::{Book, Cell, EditError, Result, same_name};
use crate::extras::{ExtrasEdit, SheetExtras};
use crate::history::Edit;
use crate::layout::{Area, Layout};
use crate::style::{Color, Horizontal, StylePatch};
use crate::table::{Look, holds, overlaps};
use crate::value::{Content, ErrorKind, Value};

/// 見出しの1つの項目。文字は、大文字と小文字を区別しない。
#[derive(Clone, Debug)]
pub enum Item {
    Number(f64),
    Text(String),
    Bool(bool),
    Error(ErrorKind),
    Year(i32),
    Month(u32),
    Blank,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Number(u64),
    Text(String),
    Bool(bool),
    Error(String),
    Year(i32),
    Month(u32),
    Blank,
}

impl Item {
    fn key(&self) -> Key {
        match self {
            // -0 と 0 は同じ項目。
            Self::Number(number) => Key::Number((number + 0.).to_bits()),
            Self::Text(text) => Key::Text(text.to_lowercase()),
            Self::Bool(on) => Key::Bool(*on),
            Self::Error(kind) => Key::Error(kind.to_string()),
            Self::Year(year) => Key::Year(*year),
            Self::Month(month) => Key::Month(*month),
            Self::Blank => Key::Blank,
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Number(_) | Self::Year(_) | Self::Month(_) => 0,
            Self::Text(_) => 1,
            Self::Bool(_) => 2,
            Self::Error(_) => 3,
            Self::Blank => 4,
        }
    }

    fn order(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => a.total_cmp(b),
            (Self::Year(a), Self::Year(b)) => a.cmp(b),
            (Self::Month(a), Self::Month(b)) => a.cmp(b),
            (Self::Text(a), Self::Text(b)) => a.to_lowercase().cmp(&b.to_lowercase()),
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }

    /// 小さい順に並んでいるか。
    pub fn is_ascending(items: &[Self]) -> bool {
        items.is_sorted_by(|a, b| a.order(b) != Ordering::Greater)
    }

    /// 画面に出す文字。`format` は、元の列の表示形式。
    pub fn label(&self, format: Option<&str>) -> String {
        match self {
            Self::Number(number) => crate::format::display(&Value::Number(*number), format),
            Self::Text(text) => text.clone(),
            Self::Bool(on) => Value::Bool(*on).to_string(),
            Self::Error(kind) => kind.to_string(),
            Self::Year(year) => format!("{year}年"),
            Self::Month(month) => format!("{month}月"),
            Self::Blank => "(空白)".to_owned(),
        }
    }

    fn cell(&self, format: Option<&Arc<str>>) -> Cell {
        match self {
            Self::Number(number) => {
                Cell { content: Content::Number(*number), format: format.cloned() }
            }
            Self::Bool(on) => Content::Bool(*on).into(),
            Self::Error(kind) => Content::Error(*kind).into(),
            _ => Content::Text(self.label(None)).into(),
        }
    }
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

/// 日付の分け方。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Part {
    #[default]
    Whole,
    Year,
    Month,
}

/// 行・列・絞り込みに置いた見出し。
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    /// 元の表の見出し。
    pub name: String,
    pub part: Part,
    /// 出さない項目。
    pub hidden: Vec<Item>,
    /// 絞り込みで選んだ、ただ1つの項目。あれば `hidden` は使わない。
    pub only: Option<Item>,
    /// 手で並べた順。空なら、小さい順。ここにない項目は、後ろに小さい順で続ける。
    pub order: Vec<Item>,
}

impl Field {
    pub fn new(name: &str, part: Part) -> Self {
        Self { name: name.to_owned(), part, hidden: Vec::new(), only: None, order: Vec::new() }
    }

    pub fn caption(&self) -> String {
        match self.part {
            Part::Whole => self.name.clone(),
            Part::Year => format!("{} (年)", self.name),
            Part::Month => format!("{} (月)", self.name),
        }
    }

    /// 項目を集計に入れるか。
    pub fn shows(&self, item: &Item) -> bool {
        match &self.only {
            Some(only) => only == item,
            None => !self.hidden.contains(item),
        }
    }

    fn is_same(&self, other: &Self) -> bool {
        same_name(&self.name, &other.name) && self.part == other.part
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Summary {
    Sum,
    Count,
    Average,
    Max,
    Min,
}

impl Summary {
    pub const ALL: [Self; 5] = [Self::Sum, Self::Count, Self::Average, Self::Max, Self::Min];

    pub fn name(self) -> &'static str {
        match self {
            Self::Sum => "合計",
            Self::Count => "個数",
            Self::Average => "平均",
            Self::Max => "最大",
            Self::Min => "最小",
        }
    }

    /// ファイルでの名前。
    pub fn key(self) -> &'static str {
        match self {
            Self::Sum => "sum",
            Self::Count => "count",
            Self::Average => "average",
            Self::Max => "max",
            Self::Min => "min",
        }
    }
}

/// 集計する値。
#[derive(Clone, Debug, PartialEq)]
pub struct Measure {
    /// 元の表の見出し。
    pub name: String,
    pub summary: Summary,
    /// ファイルにあった独自の呼び名。
    pub caption: Option<String>,
    /// ファイルにあった表示形式。`None` なら、元の列に合わせる。
    pub format: Option<Arc<str>>,
}

impl Measure {
    pub fn new(name: &str, summary: Summary) -> Self {
        Self { name: name.to_owned(), summary, caption: None, format: None }
    }
}

/// 元の表の場所。
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Area {
        sheet: String,
        area: Area,
    },
    /// テーブルの名前。テーブルが広がれば、元の表も広がる。
    Table(String),
    /// 元の表が消えた。
    Lost,
}

/// ピボットテーブルの組み立て方。
#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    pub source: Source,
    pub rows: Vec<Field>,
    pub columns: Vec<Field>,
    pub filters: Vec<Field>,
    pub values: Vec<Measure>,
    pub subtotals: bool,
    /// 下端の総計の行。
    pub total_row: bool,
    /// 右端の総計の列。
    pub total_column: bool,
}

impl Setup {
    pub fn new(source: Source) -> Self {
        Self {
            source,
            rows: Vec::new(),
            columns: Vec::new(),
            filters: Vec::new(),
            values: Vec::new(),
            subtotals: true,
            total_row: true,
            total_column: true,
        }
    }

    /// 行・列・絞り込みの順の、すべての見出し。[`Report::fields`] と同じ並び。
    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        self.rows.iter().chain(&self.columns).chain(&self.filters)
    }

    pub fn fields_mut(&mut self) -> impl Iterator<Item = &mut Field> {
        self.rows.iter_mut().chain(&mut self.columns).chain(&mut self.filters)
    }

    /// 値の呼び名。同じものには番号を付ける。
    pub fn captions(&self) -> Vec<String> {
        let mut made: Vec<String> = Vec::new();
        for value in &self.values {
            let plain = || format!("{} / {}", value.summary.name(), value.name);
            let stem = value.caption.clone().unwrap_or_else(plain);
            let taken = |name: &String| made.iter().any(|known| same_name(known, name));
            let mut names =
                std::iter::once(stem.clone()).chain((2..).map(|number| format!("{stem}{number}")));
            let name = names.find(|name| !taken(name)).unwrap_or_default();
            made.push(name);
        }
        made
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Leaf,
    /// 下に細かい行を持つ行。または、小計の列。
    Group,
    Total,
}

/// 書き出した1行か1列。
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub kind: LineKind,
    /// 見出しごとの、項目の番号。
    pub path: Vec<u32>,
    /// 列では、値の番号。
    pub value: usize,
}

/// 見出しの1つについて、元の表にあったもの。
#[derive(Clone, Debug, PartialEq)]
pub struct Items {
    /// 並べた順の、すべての項目。出さないものも含む。
    pub all: Vec<Item>,
    pub format: Option<Arc<str>>,
    /// 年や月で分けたときの、日付の範囲。
    pub range: Option<(f64, f64)>,
}

/// 最後に集計したときの結果。
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// 元の表の見出し。
    pub headers: Vec<String>,
    pub fields: Vec<Items>,
    /// 値ごとの表示形式。
    pub formats: Vec<Option<Arc<str>>>,
    pub rows: Vec<Line>,
    pub columns: Vec<Line>,
    /// 上端の見出しの行の数。
    pub head: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pivot {
    /// シートの中での番号。
    pub id: u32,
    pub name: String,
    /// 絞り込みの欄を除いた範囲。
    pub area: Area,
    /// 絞り込みの欄の数。範囲の上に、1行空けて並ぶ。
    pub filters: u32,
    /// 上端の見出しの行の数。
    pub head: u32,
    /// 見出しの下の行の、種類と深さ。
    pub marks: Arc<Vec<(LineKind, u8)>>,
    /// `None` なら、このアプリでは直せないので、見せるだけにする。
    pub setup: Option<Arc<Setup>>,
    pub report: Option<Arc<Report>>,
    /// アプリで作り直した。ファイルの部品を書き直す。
    pub edited: bool,
    /// ファイルにあった部品の名前。
    pub origin: Option<String>,
}

impl Pivot {
    /// 絞り込みの欄を含む範囲。
    pub fn whole(&self) -> Area {
        let mut area = self.area;
        if self.filters > 0 {
            area.first.row = area.first.row.saturating_sub(self.filters + 1).max(1);
            area.last.column = area.last.column.max(area.first.column + 1);
        }
        area
    }

    /// 自分で書いたセルか。絞り込みの欄の右や、すぐ下の空いた行は、書いていない。
    fn owns(&self, at: Pos) -> bool {
        let whole = self.whole();
        self.area.contains(at)
            || (whole.contains(at)
                && at.row + 1 < self.area.first.row
                && at.column <= whole.first.column + 1)
    }

    pub(crate) fn without_origin(&self) -> Self {
        Self { id: 0, origin: None, report: None, ..self.clone() }
    }
}

/// 元の表の1つの列。
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub name: String,
    pub is_date: bool,
    pub is_number: bool,
}

const LOCKED: &str = "このピボットテーブルは、Excel でだけ直せます";

/// 列を自動で広げるときの上限。
const WIDEST: f32 = 280.;

/// 11ポイントの文字で書いたときの、おおよその幅。
fn text_width(cell: &Cell) -> f32 {
    if cell.content == Content::Empty {
        return 0.;
    }
    let shown = crate::format::display(&cell.content.plain(), cell.format.as_deref());
    shown.chars().map(|c| if c.is_ascii() { 8.5 } else { 15. }).sum::<f32>() + 16.
}

fn refuse<T>(text: impl Into<String>) -> Result<T> {
    Err(EditError::Pivot(text.into()))
}

/// 集計の途中の値。
#[derive(Clone, Copy)]
struct Tally {
    /// 空でないものの数。
    count: u64,
    /// 数の個数。
    numbers: u64,
    sum: f64,
    max: f64,
    min: f64,
    error: Option<ErrorKind>,
}

impl Tally {
    const EMPTY: Self = Self {
        count: 0,
        numbers: 0,
        sum: 0.,
        max: f64::NEG_INFINITY,
        min: f64::INFINITY,
        error: None,
    };

    fn add(&mut self, value: &Value) {
        match value {
            Value::Empty => return,
            Value::Number(number) => {
                self.numbers += 1;
                self.sum += number;
                self.max = self.max.max(*number);
                self.min = self.min.min(*number);
            }
            Value::Error(kind) => self.error = self.error.or(Some(*kind)),
            Value::Text(_) | Value::Bool(_) => {}
        }
        self.count += 1;
    }

    fn result(&self, summary: Summary) -> Content {
        if self.count == 0 {
            return Content::Empty;
        }
        if let (Some(kind), true) = (self.error, summary != Summary::Count) {
            return Content::Error(kind);
        }
        let found = self.numbers > 0;
        Content::Number(match summary {
            Summary::Sum => self.sum,
            Summary::Count => self.count as f64,
            Summary::Average if !found => return Content::Error(ErrorKind::Div),
            Summary::Average => self.sum / self.numbers as f64,
            Summary::Max if found => self.max,
            Summary::Min if found => self.min,
            Summary::Max | Summary::Min => 0.,
        })
    }
}

/// 見出しの組み合わせの木。0番が根（全体）。
struct Tree {
    /// 親と、項目の番号と、深さ。
    nodes: Vec<(u32, u32)>,
    children: Vec<Vec<u32>>,
    known: HashMap<(u32, u32), u32>,
}

impl Tree {
    fn new() -> Self {
        Self { nodes: vec![(0, 0)], children: vec![Vec::new()], known: HashMap::new() }
    }

    fn child(&mut self, parent: u32, item: u32) -> u32 {
        *self.known.entry((parent, item)).or_insert_with(|| {
            let id = self.nodes.len() as u32;
            self.nodes.push((parent, item));
            self.children.push(Vec::new());
            self.children[parent as usize].push(id);
            id
        })
    }
}

/// 項目を集める途中の、1つの見出し。
struct Gather<'a> {
    field: &'a Field,
    column: usize,
    items: Vec<Item>,
    hidden: Vec<bool>,
    known: HashMap<Key, u32>,
    /// 同じ書き方の文字を、すぐに引く。
    texts: HashMap<String, u32>,
    format: Option<Arc<str>>,
    seen: bool,
    range: Option<(f64, f64)>,
}

impl Gather<'_> {
    fn id(&mut self, value: &Value) -> Result<u32> {
        if let Value::Text(text) = value
            && let Some(id) = self.texts.get(text)
        {
            return Ok(*id);
        }
        let item = match (self.field.part, value) {
            (_, Value::Empty) => Item::Blank,
            (Part::Whole, Value::Number(number)) => Item::Number(*number),
            (Part::Whole, Value::Text(text)) => Item::Text(text.clone()),
            (Part::Whole, Value::Bool(on)) => Item::Bool(*on),
            (Part::Whole, Value::Error(kind)) => Item::Error(*kind),
            (part, value) => {
                let date = match value {
                    Value::Number(number) => crate::date::parts(*number),
                    _ => None,
                };
                if let (Some(_), Value::Number(number)) = (date, value) {
                    let (low, high) = self.range.unwrap_or((*number, *number));
                    self.range = Some((low.min(*number), high.max(*number)));
                }
                let Some((year, month, _)) = date else {
                    return refuse(format!(
                        "「{}」に日付でない値があるため、年や月で分けられません",
                        self.field.name
                    ));
                };
                if part == Part::Year { Item::Year(year) } else { Item::Month(month) }
            }
        };
        let id = *self.known.entry(item.key()).or_insert_with(|| {
            self.hidden.push(!self.field.shows(&item));
            self.items.push(item);
            self.items.len() as u32 - 1
        });
        if let Value::Text(text) = value {
            self.texts.insert(text.clone(), id);
        }
        Ok(id)
    }

    /// 並べた順にした項目と、集めた番号から新しい番号への対応。
    fn sorted(self) -> (Items, Vec<u32>) {
        let place: HashMap<Key, usize> =
            self.field.order.iter().enumerate().map(|(at, item)| (item.key(), at)).collect();
        let place = |item: &Item| place.get(&item.key()).copied().unwrap_or(usize::MAX);
        let mut order: Vec<usize> = (0..self.items.len()).collect();
        order.sort_by(|a, b| {
            let (a, b) = (&self.items[*a], &self.items[*b]);
            place(a).cmp(&place(b)).then_with(|| a.order(b))
        });
        let mut now = vec![0; order.len()];
        for (new, old) in order.iter().enumerate() {
            now[*old] = new as u32;
        }
        let all = order.iter().map(|old| self.items[*old].clone()).collect();
        (Items { all, format: self.format, range: self.range }, now)
    }
}

/// 木を、出す順の行（か列）にする。`node` は、それぞれの行の節の番号。
fn unfold(tree: &Tree, ranks: &[Vec<u32>], depth: usize, groups_after: bool) -> Vec<(Line, u32)> {
    fn walk(
        tree: &Tree,
        ranks: &[Vec<u32>],
        (depth, after): (usize, bool),
        node: u32,
        path: &mut Vec<u32>,
        lines: &mut Vec<(Line, u32)>,
    ) {
        let level = path.len();
        let mut children: Vec<(u32, u32)> = tree.children[node as usize]
            .iter()
            .map(|child| (ranks[level][tree.nodes[*child as usize].1 as usize], *child))
            .collect();
        children.sort_unstable();
        for (item, child) in children {
            path.push(item);
            let is_leaf = path.len() == depth;
            let kind = if is_leaf { LineKind::Leaf } else { LineKind::Group };
            let line = Line { kind, path: path.clone(), value: 0 };
            if is_leaf {
                lines.push((line, child));
            } else if after {
                walk(tree, ranks, (depth, after), child, path, lines);
                lines.push((line, child));
            } else {
                lines.push((line, child));
                walk(tree, ranks, (depth, after), child, path, lines);
            }
            path.pop();
        }
    }
    let mut lines = Vec::new();
    if depth > 0 {
        walk(tree, ranks, (depth, groups_after), 0, &mut Vec::new(), &mut lines);
    }
    lines
}

/// 元の表の今の中身から分かること。
#[derive(Clone, Debug)]
pub struct State {
    pub headers: Vec<Header>,
    pub report: Report,
    pub is_stale: bool,
}

/// 書き出すセル。番地は、範囲の左上を (0, 0) とする。
struct Made {
    report: Report,
    cells: Vec<((u32, u32), Cell)>,
    size: (u32, u32),
}

/// セルの見た目。青い見出しと、太字の総計。
pub fn look(pivot: &Pivot, at: Pos) -> Look {
    let mut look = Look::default();
    let whole = pivot.whole();
    if !whole.contains(at) {
        return look;
    }
    let blue = Some(Color::new(0xD9, 0xE1, 0xF2));
    let line = Some(Color::new(0x8E, 0xA9, 0xDB));
    if at.row < pivot.area.first.row {
        // 絞り込みの欄。
        if at.row + 1 < pivot.area.first.row && at.column <= whole.first.column + 1 {
            look.fill = blue;
            look.text = Some(Color::BLACK);
        }
        return look;
    }
    let row = at.row - pivot.area.first.row;
    if row < pivot.head {
        look = Look { fill: blue, text: Some(Color::BLACK), bold: true, ..look };
        look.bottom = line.filter(|_| row + 1 == pivot.head);
        return look;
    }
    match pivot.marks.get((row - pivot.head) as usize) {
        Some((LineKind::Total, _)) => {
            look = Look { fill: blue, text: Some(Color::BLACK), bold: true, ..look };
            look.top = line;
        }
        Some((LineKind::Group, _)) => look.bold = true,
        _ => {}
    }
    look
}

impl Book {
    pub fn pivots(&self, sheet: usize) -> &[Pivot] {
        &self.extras(sheet).pivots
    }

    pub fn pivot_at(&self, sheet: usize, at: Pos) -> Option<&Pivot> {
        self.pivots(sheet).iter().find(|pivot| pivot.whole().contains(at))
    }

    fn pivot(&self, sheet: usize, id: u32) -> Result<&Pivot> {
        let found = self.pivots(sheet).iter().find(|pivot| pivot.id == id);
        found.ok_or_else(|| EditError::Pivot("ピボットテーブルがありません".into()))
    }

    /// 元の表の、見出しを含む範囲。使っている行までに縮める。
    fn pivot_source(&self, source: &Source) -> Result<(usize, Area)> {
        let (sheet, area) = match source {
            Source::Lost => {
                return refuse("元の表が見つかりません。「元の表」に範囲を入れてください");
            }
            Source::Table(name) => {
                let found = self.all_tables().find(|(_, table)| same_name(&table.name, name));
                let Some((sheet, table)) = found else {
                    return refuse(format!(
                        "元のテーブル「{name}」が見つかりません。「元の表」に範囲を入れてください"
                    ));
                };
                if !table.header {
                    return refuse(format!("テーブル「{name}」に見出しの行がありません"));
                }
                (sheet, table.filter_area())
            }
            Source::Area { sheet, area } => {
                let Some(index) = self.sheet_index(sheet) else {
                    return refuse(format!("元の表のシート「{sheet}」がありません"));
                };
                (index, *area)
            }
        };
        if area.last.row <= area.first.row {
            return refuse("元の表には、見出しの行と、その下のデータが要ります");
        }
        Ok((sheet, area))
    }

    /// 元の表の見出し。空の見出しは断り、同じものには番号を付ける。
    fn pivot_columns(&self, sheet: usize, area: Area) -> Result<Vec<String>> {
        // 列全体のような広い範囲では、右の空の列を除く。
        let mut texts = BTreeMap::new();
        self.visit_rows_in(sheet, area.first.row..area.first.row + 1, |_, used| {
            for item in used {
                let value = item.result.clone().unwrap_or_else(|| item.cell.content.plain());
                let text = crate::format::display(&value, item.cell.format.as_deref());
                if area.contains(Pos::new(area.first.row, item.column)) && !text.is_empty() {
                    texts.insert(item.column, text);
                }
            }
            true
        });
        let last = match texts.keys().next_back() {
            Some(last) if area.last.column - area.first.column >= 1_000 => *last,
            Some(_) => area.last.column,
            None => return refuse("元の表の1行目に、見出しがありません"),
        };
        let mut found: Vec<String> = Vec::new();
        let mut known = HashSet::new();
        for column in area.first.column..=last {
            let Some(text) = texts.remove(&column) else {
                return refuse(format!(
                    "元の表の{}の見出しが空です。見出しを入れてください",
                    Pos::new(area.first.row, column)
                ));
            };
            let mut name = text.clone();
            let mut number = 2;
            while !known.insert(name.to_lowercase()) {
                name = format!("{text}{number}");
                number += 1;
            }
            found.push(name);
        }
        Ok(found)
    }

    /// 元の表の列。型は、見出しの下の初めの値で決める。
    pub fn pivot_headers(&self, source: &Source) -> Result<Vec<Header>> {
        let (sheet, area) = self.pivot_source(source)?;
        let names = self.pivot_columns(sheet, area)?;
        let mut kinds: Vec<Option<(bool, bool)>> = vec![None; names.len()];
        let mut left = names.len();
        self.visit_rows_in(sheet, area.first.row + 1..area.last.row + 1, |_, used| {
            for item in used {
                let Some(kind) = item
                    .column
                    .checked_sub(area.first.column)
                    .and_then(|index| kinds.get_mut(index as usize))
                else {
                    continue;
                };
                let is_number = match item.result.as_ref() {
                    Some(value) => matches!(value, Value::Number(_)),
                    None => matches!(item.cell.content, Content::Number(_)),
                };
                let is_empty = item.result.is_none() && item.cell.content == Content::Empty;
                if kind.is_none() && !is_empty {
                    let format = item.cell.format.as_deref();
                    let is_date = is_number && format.is_some_and(crate::format::is_date);
                    *kind = Some((is_date, is_number && !is_date));
                    left -= 1;
                }
            }
            left > 0
        });
        let named = names.into_iter().zip(kinds).map(|(name, kind)| {
            let (is_date, is_number) = kind.unwrap_or_default();
            Header { name, is_date, is_number }
        });
        Ok(named.collect())
    }

    /// 「売上!A1:D20」やテーブルの名前を、元の表の場所にする。
    pub fn read_pivot_source(&self, text: &str, sheet: usize) -> Result<Source> {
        let text = text.trim().trim_start_matches('=');
        if let Some((_, table)) = self.all_tables().find(|(_, table)| same_name(&table.name, text))
        {
            return Ok(Source::Table(table.name.clone()));
        }
        let (name, area) = match text.rsplit_once('!') {
            Some((name, area)) => {
                let name = name.trim();
                let quoted = name.strip_prefix('\'').and_then(|name| name.strip_suffix('\''));
                (quoted.map_or(name.to_owned(), |name| name.replace("''", "'")), area)
            }
            None => (self.data(sheet)?.name.clone(), text),
        };
        let Some(area) = Area::parse(area) else {
            return refuse("元の表は「シート名!A1:D20」の形か、テーブルの名前で入れてください");
        };
        let Some(index) = self.sheet_index(&name) else {
            return refuse(format!("シート「{name}」がありません"));
        };
        Ok(Source::Area { sheet: self.data(index)?.name.clone(), area })
    }

    /// 元の表の場所を、[`Book::read_pivot_source`] が読める文字にする。
    pub fn pivot_source_text(source: &Source) -> String {
        match source {
            Source::Table(name) => name.clone(),
            Source::Area { sheet, area } => {
                let is_plain = !sheet.starts_with(|c: char| c.is_ascii_digit())
                    && sheet.chars().all(|c| c.is_alphanumeric() || c == '_');
                let sheet = if is_plain {
                    sheet.clone()
                } else {
                    format!("'{}'", sheet.replace('\'', "''"))
                };
                format!("{sheet}!{area}")
            }
            Source::Lost => String::new(),
        }
    }

    fn check_setup(setup: &Setup, headers: &[String]) -> Result<()> {
        if setup.rows.is_empty() || setup.values.is_empty() {
            return refuse("「行」と「値」に、見出しを1つ以上入れてください");
        }
        let names = setup.fields().map(|f| &f.name).chain(setup.values.iter().map(|v| &v.name));
        for name in names {
            if !headers.iter().any(|header| same_name(header, name)) {
                return refuse(format!("元の表に、見出し「{name}」がありません"));
            }
        }
        let fields: Vec<&Field> = setup.fields().collect();
        for (index, field) in fields.iter().enumerate() {
            for other in &fields[index + 1..] {
                if field.is_same(other) {
                    return refuse(format!("「{}」は、1か所にだけ置けます", field.caption()));
                }
                let mixed = (field.part == Part::Whole) != (other.part == Part::Whole);
                if mixed && same_name(&field.name, &other.name) {
                    return refuse(format!(
                        "「{}」は、日付そのままと、年や月とを、同時には置けません",
                        field.name
                    ));
                }
            }
        }
        Ok(())
    }

    /// 元の表を集計する。`stop` が真になったら、途中でやめる。
    fn summarize(&self, setup: &Setup, stop: &dyn Fn() -> bool) -> Result<Made> {
        let (sheet, area) = self.pivot_source(&setup.source)?;
        let headers = self.pivot_columns(sheet, area)?;
        Self::check_setup(setup, &headers)?;
        let place = |name: &str| {
            headers.iter().position(|header| same_name(header, name)).unwrap_or_default()
        };
        let mut gather: Vec<Gather> = setup
            .fields()
            .map(|field| Gather {
                field,
                column: place(&field.name),
                items: Vec::new(),
                hidden: Vec::new(),
                known: HashMap::new(),
                texts: HashMap::new(),
                format: None,
                seen: false,
                range: None,
            })
            .collect();
        let measures: Vec<usize> = setup.values.iter().map(|value| place(&value.name)).collect();
        let mut formats: Vec<Option<Option<Arc<str>>>> = vec![None; measures.len()];

        // 元の表を1回だけ読み、見出しの組み合わせごとに足し込む。
        let (row_count, column_count) = (setup.rows.len(), setup.columns.len());
        let mut trees = [Tree::new(), Tree::new()];
        let mut places: HashMap<(u32, u32), u32> = HashMap::new();
        let mut tallies: Vec<Tally> = Vec::new();
        let mut paths = [Vec::new(), Vec::new()];
        let mut add = |values: &[Value], gather: &mut Vec<Gather>| -> Result<()> {
            for path in &mut paths {
                path.clear();
                path.push(0);
            }
            let mut ids = Vec::with_capacity(gather.len());
            let mut shown = true;
            for field in gather.iter_mut() {
                let id = field.id(&values[field.column])?;
                shown &= !field.hidden[id as usize];
                ids.push(id);
            }
            if !shown {
                return Ok(());
            }
            for (index, id) in ids[..row_count + column_count].iter().enumerate() {
                let side = usize::from(index >= row_count);
                let parent = paths[side].last().copied().unwrap_or(0);
                let node = trees[side].child(parent, *id);
                paths[side].push(node);
            }
            for row in &paths[0] {
                for column in &paths[1] {
                    let at = *places.entry((*row, *column)).or_insert_with(|| {
                        let at = tallies.len() as u32;
                        tallies.extend(std::iter::repeat_n(Tally::EMPTY, measures.len()));
                        at
                    }) as usize;
                    for (tally, column) in tallies[at..].iter_mut().zip(&measures) {
                        tally.add(&values[*column]);
                    }
                }
            }
            Ok(())
        };
        let mut values = vec![Value::Empty; headers.len()];
        let mut visited = 0;
        let mut done = Ok(());
        self.visit_rows_in(sheet, area.first.row + 1..area.last.row + 1, |row, used| {
            if row % 4096 == 0 && stop() {
                done = refuse("途中でやめました");
                return false;
            }
            values.fill(Value::Empty);
            let mut any = false;
            for item in used {
                let Some(index) = item.column.checked_sub(area.first.column) else { continue };
                let index = index as usize;
                let Some(value) = values.get_mut(index) else { continue };
                *value = item.result.clone().unwrap_or_else(|| item.cell.content.plain());
                if *value == Value::Empty {
                    continue;
                }
                any = true;
                for field in gather.iter_mut().filter(|field| field.column == index && !field.seen)
                {
                    field.seen = true;
                    field.format = item.cell.format.clone();
                }
                for (format, column) in formats.iter_mut().zip(&measures) {
                    if *column == index && format.is_none() {
                        *format = Some(item.cell.format.clone());
                    }
                }
            }
            if any {
                visited += 1;
                done = add(&values, &mut gather);
            }
            done.is_ok()
        });
        done?;
        // 範囲の中の空の行は、Excel と同じく「(空白)」の項目になる。
        let is_wide = area.last.row - area.first.row >= 100_000 || visited == 0;
        if visited < area.last.row - area.first.row && !is_wide {
            values.fill(Value::Empty);
            add(&values, &mut gather)?;
        }
        if visited == 0 {
            return refuse("元の表に、データがありません");
        }

        let (fields, ranks): (Vec<Items>, Vec<Vec<u32>>) =
            gather.into_iter().map(Gather::sorted).unzip();
        for (field, items) in setup.fields().zip(&fields) {
            if !items.all.iter().any(|item| field.shows(item)) {
                return refuse(format!(
                    "「{}」に、出す項目がありません。出す項目を選び直してください",
                    field.caption()
                ));
            }
        }
        let mut rows = unfold(&trees[0], &ranks, row_count, false);
        if setup.total_row {
            rows.push((Line { kind: LineKind::Total, path: Vec::new(), value: 0 }, 0));
        }
        let mut columns = unfold(&trees[1], &ranks[row_count..], column_count, true);
        if !setup.subtotals {
            columns.retain(|(line, _)| line.kind == LineKind::Leaf);
        }
        if column_count == 0 {
            columns.push((Line { kind: LineKind::Leaf, path: Vec::new(), value: 0 }, 0));
        } else if setup.total_column {
            columns.push((Line { kind: LineKind::Total, path: Vec::new(), value: 0 }, 0));
        }
        let columns: Vec<(Line, u32)> = columns
            .into_iter()
            .flat_map(|(line, node)| {
                (0..measures.len()).map(move |value| (Line { value, ..line.clone() }, node))
            })
            .collect();
        let formats: Vec<Option<Arc<str>>> = setup
            .values
            .iter()
            .zip(formats)
            .map(|(value, format)| {
                let own = format.flatten().filter(|format| {
                    value.summary != Summary::Count && !format.eq_ignore_ascii_case("general")
                });
                value.format.clone().or(own)
            })
            .collect();

        let several = measures.len() > 1;
        let head = match column_count {
            0 => 1,
            count => 1 + count as u32 + u32::from(several),
        };
        let size = (head as usize + rows.len(), 1 + columns.len());
        if size.0 > MAX_ROWS as usize || size.1 > MAX_COLUMNS as usize {
            return refuse("結果が大きすぎて、シートに収まりません。見出しを減らしてください");
        }
        if places.len() * measures.len() > 5_000_000 {
            return refuse("結果のセルが多すぎます。見出しを減らしてください");
        }

        // 見出し。
        let captions = setup.captions();
        let text = |text: &str| Cell::from(Content::Text(text.to_owned()));
        let mut cells = vec![((head - 1, 0), text("行ラベル"))];
        if column_count == 0 {
            for (index, caption) in captions.iter().enumerate() {
                cells.push(((0, index as u32 + 1), text(caption)));
            }
        } else {
            if !several {
                cells.push(((0, 0), text(&captions[0])));
            }
            cells.push(((0, 1), text("列ラベル")));
            let mut before: &[u32] = &[];
            for (index, (line, _)) in columns.iter().enumerate() {
                let at = index as u32 + 1;
                let caption = several.then(|| captions[line.value].as_str());
                if let (Some(caption), LineKind::Leaf) = (caption, line.kind) {
                    cells.push(((head - 1, at), text(caption)));
                    if line.value > 0 {
                        continue;
                    }
                }
                let names = &fields[row_count..];
                let depth = line.path.len();
                match line.kind {
                    LineKind::Total => {
                        let name = caption.map_or("総計".into(), |name| format!("全体の {name}"));
                        cells.push(((1, at), text(&name)));
                    }
                    LineKind::Group => {
                        let items = &names[depth - 1];
                        let item = &items.all[line.path[depth - 1] as usize];
                        let label = item.label(items.format.as_deref());
                        let name = format!("{label} {}", caption.unwrap_or("集計"));
                        cells.push(((depth as u32, at), text(&name)));
                    }
                    LineKind::Leaf => {
                        let same = line.path.iter().zip(before).take_while(|(a, b)| a == b).count();
                        for (level, item) in line.path.iter().enumerate().skip(same) {
                            let items = &names[level];
                            let cell = items.all[*item as usize].cell(items.format.as_ref());
                            cells.push(((level as u32 + 1, at), cell));
                        }
                        before = &line.path;
                    }
                }
            }
        }
        // 本体。
        for (index, (line, row)) in rows.iter().enumerate() {
            let at = head + index as u32;
            let label = match line.path.last() {
                None => text("総計"),
                Some(item) => {
                    let items = &fields[line.path.len() - 1];
                    items.all[*item as usize].cell(items.format.as_ref())
                }
            };
            cells.push(((at, 0), label));
            if line.kind == LineKind::Group && !setup.subtotals {
                continue;
            }
            for (index, (line, column)) in columns.iter().enumerate() {
                let Some(place) = places.get(&(*row, *column)) else { continue };
                let tally = &tallies[*place as usize + line.value];
                let content = tally.result(setup.values[line.value].summary);
                if content != Content::Empty {
                    let format = formats[line.value].clone();
                    cells.push(((at, index as u32 + 1), Cell { content, format }));
                }
            }
        }
        let report = Report {
            headers,
            fields,
            formats,
            rows: rows.into_iter().map(|(line, _)| line).collect(),
            columns: columns.into_iter().map(|(line, _)| line).collect(),
            head,
        };
        Ok(Made { report, cells, size: (size.0 as u32, size.1 as u32) })
    }

    /// 絞り込みの欄のセル。
    fn filter_cells(setup: &Setup, report: &Report) -> Vec<((u32, u32), Cell)> {
        let known = &report.fields[setup.rows.len() + setup.columns.len()..];
        let mut cells = Vec::new();
        for (row, (field, items)) in setup.filters.iter().zip(known).enumerate() {
            let mut shown = items.all.iter().filter(|item| field.shows(item));
            let some_hidden =
                field.only.is_some() || items.all.iter().any(|item| !field.shows(item));
            let cell = match (shown.next(), shown.next()) {
                (Some(item), None) if some_hidden => item.cell(items.format.as_ref()),
                _ if some_hidden => Content::Text("(複数のアイテム)".to_owned()).into(),
                _ => Content::Text("(すべて)".to_owned()).into(),
            };
            cells.push(((row as u32, 0), Content::Text(field.caption()).into()));
            cells.push(((row as u32, 1), cell));
        }
        cells
    }

    /// 組み立て方に従って集計し直し、シートに書く。`old` は今あるもの。
    fn build_pivot(
        &self,
        sheet: usize,
        top: Pos,
        old: Option<&Pivot>,
        (id, name): (u32, String),
        (setup, made): (Setup, Made),
    ) -> Result<Vec<Edit>> {
        let filters = setup.filters.len() as u32;
        let above = if filters > 0 { filters + 1 } else { 0 };
        let first = Pos::new(top.row + above, top.column);
        let last = Pos::new(first.row + made.size.0 - 1, first.column + made.size.1 - 1);
        if !last.is_valid() {
            return Err(EditError::OutOfRange);
        }
        let marks = made.report.rows.iter();
        let marks: Vec<_> =
            marks.map(|line| (line.kind, line.path.len().saturating_sub(1) as u8)).collect();
        let pivot = Pivot {
            id,
            name,
            area: Area { first, last },
            filters,
            head: made.report.head,
            marks: Arc::new(marks),
            setup: None,
            report: None,
            edited: true,
            origin: old.and_then(|old| old.origin.clone()),
        };
        self.check_pivot_place(sheet, &pivot, old, &setup)?;

        let mut cells: BTreeMap<Pos, Cell> = BTreeMap::new();
        if let Some(old) = old {
            for (at, _) in self.non_empty_in_area_except(sheet, old.whole(), Pos::new(0, 0)) {
                if old.owns(at) {
                    cells.insert(at, Cell::default());
                }
            }
        }
        for ((row, column), cell) in Self::filter_cells(&setup, &made.report) {
            cells.insert(Pos::new(top.row + row, top.column + column), cell);
        }
        for ((row, column), cell) in made.cells {
            cells.insert(Pos::new(first.row + row, first.column + column), cell);
        }
        let mut widths: BTreeMap<u32, f32> = BTreeMap::new();
        for (at, cell) in &cells {
            let width = widths.entry(at.column).or_default();
            *width = width.max(text_width(cell));
        }
        let changes = self.validated_changes(sheet, cells.into_iter().collect())?;

        let before = self.extras(sheet).clone();
        let mut after = before.clone();
        // 見出しと数が読める幅まで広げる。狭くはしない。
        for (column, width) in widths {
            let width = width.min(WIDEST);
            if width > after.sizes.kept_width(column) {
                after.sizes.load_width(column, width);
            }
        }
        let labels = |area: Area, head: u32| Area {
            first: Pos::new(area.first.row + head, area.first.column),
            last: Pos::new(area.last.row, area.first.column),
        };
        let indent = |horizontal, indent| StylePatch {
            horizontal: Some(horizontal),
            indent: Some(indent),
            ..StylePatch::default()
        };
        if let Some(old) = old {
            after.style.apply(labels(old.area, old.head), &indent(Horizontal::General, 0));
        }
        after.style.apply(labels(pivot.area, pivot.head), &indent(Horizontal::Left, 0));
        for (index, (_, level)) in pivot.marks.iter().enumerate().filter(|(_, mark)| mark.1 > 0) {
            let at = Pos::new(first.row + pivot.head + index as u32, first.column);
            after.style.apply(Area::cell(at), &indent(Horizontal::Left, *level));
        }
        let pivot = Pivot { setup: Some(setup.into()), report: Some(made.report.into()), ..pivot };
        let pivots = Arc::make_mut(&mut after.pivots);
        match pivots.iter_mut().find(|known| known.id == id) {
            Some(known) => *known = pivot,
            None => pivots.push(pivot),
        }
        let mut edits = Vec::new();
        if after != before {
            let (before, after) = (before.into(), after.into());
            edits.push(Edit::Extras(ExtrasEdit::Sheet { sheet, before, after }));
        }
        if !changes.is_empty() {
            edits.push(Edit::Cells { sheet, changes });
        }
        Ok(edits)
    }

    /// 書き出す場所に、ほかのものがないことを確かめる。
    fn check_pivot_place(
        &self,
        sheet: usize,
        new: &Pivot,
        old: Option<&Pivot>,
        setup: &Setup,
    ) -> Result<()> {
        let whole = new.whole();
        let id = old.map(|old| old.id);
        let (from, source) = self.pivot_source(&setup.source)?;
        if from == sheet && overlaps(source, whole) {
            return refuse("元の表と重なる場所には出せません");
        }
        if self.pivots(sheet).iter().any(|p| Some(p.id) != id && overlaps(p.whole(), whole)) {
            return refuse("ほかのピボットテーブルと重なります。離れた場所に出してください");
        }
        if self.tables(sheet).iter().any(|table| overlaps(table.area, whole)) {
            return refuse("テーブルと重なります。離れた場所に出してください");
        }
        if self.merges(sheet).all().iter().any(|merge| overlaps(*merge, whole)) {
            return refuse("結合したセルと重なります。先に結合を解除してください");
        }
        let others = self.non_empty_in_area_except(sheet, whole, Pos::new(0, 0));
        let other =
            others.iter().find(|(at, _)| new.owns(*at) && old.is_none_or(|old| !old.owns(*at)));
        match other {
            Some((at, _)) => refuse(format!(
                "{at}に中身があり、出すと上書きしてしまいます。そこを空けるか、離れた場所に出してください"
            )),
            None => Ok(()),
        }
    }

    /// 元の表に合いそうな組み立て方。初めの文字の列を行に、初めの数の列を値に置く。
    pub fn suggest_pivot(&self, source: Source) -> Result<Setup> {
        let headers = self.pivot_headers(&source)?;
        let mut setup = Setup::new(source);
        let row = headers.iter().find(|h| !h.is_number && !h.is_date);
        let row = row.or(headers.first());
        let number = headers.iter().find(|h| h.is_number && Some(*h) != row);
        if let Some(row) = row {
            setup.rows.push(Field::new(&row.name, Part::Whole));
            setup.values.push(match number {
                Some(number) => Measure::new(&number.name, Summary::Sum),
                None => Measure::new(&row.name, Summary::Count),
            });
        }
        Ok(setup)
    }

    /// ピボットテーブルを作る。`target` が `None` なら、新しいシートに出す。
    pub fn add_pivot(
        &mut self,
        target: Option<(usize, Pos)>,
        setup: Setup,
    ) -> Result<(usize, u32)> {
        // シートを足す前に、集計できることを確かめる。
        let made = self.summarize(&setup, &|| false)?;
        let is_new = target.is_none();
        let (sheet, top) = match target {
            Some(target) => target,
            None => (self.add_sheet()?, Pos::new(1, 1)),
        };
        self.data(sheet)?;
        let id = self.pivots(sheet).iter().map(|pivot| pivot.id).max().unwrap_or(0) + 1;
        let taken: Vec<&str> = (0..self.sheet_names().count())
            .flat_map(|sheet| self.pivots(sheet))
            .map(|pivot| pivot.name.as_str())
            .collect();
        let name = (1..).map(|number| format!("ピボットテーブル{number}"));
        let name = name.into_iter().find(|name| !taken.iter().any(|known| same_name(known, name)));
        let made = self
            .build_pivot(sheet, top, None, (id, name.unwrap_or_default()), (setup, made))
            .and_then(|edits| self.perform_many("ピボットテーブルの作成", edits));
        match made {
            Ok(()) => {
                if is_new {
                    self.join_last_steps();
                }
                Ok((sheet, id))
            }
            Err(error) => {
                if is_new {
                    self.undo()?;
                }
                Err(error)
            }
        }
    }

    fn rebuild_pivot(
        &mut self,
        sheet: usize,
        id: u32,
        label: &'static str,
        change: impl FnOnce(&mut Setup),
    ) -> Result<()> {
        let old = self.pivot(sheet, id)?.clone();
        let Some(setup) = &old.setup else {
            return refuse(LOCKED);
        };
        let mut setup = (**setup).clone();
        change(&mut setup);
        let made = self.summarize(&setup, &|| false)?;
        let named = (id, old.name.clone());
        let edits = self.build_pivot(sheet, old.whole().first, Some(&old), named, (setup, made))?;
        self.perform_many(label, edits)
    }

    /// 書かずに集計だけして、項目の一覧などを返す。
    pub fn pivot_report(&self, setup: &Setup) -> Result<Report> {
        self.summarize(setup, &|| false).map(|made| made.report)
    }

    /// 組み立て方を変えて、集計し直す。
    pub fn change_pivot(
        &mut self,
        sheet: usize,
        id: u32,
        change: impl FnOnce(&mut Setup),
    ) -> Result<()> {
        self.rebuild_pivot(sheet, id, "ピボットテーブルの変更", change)
    }

    /// 元の表の今の中身で、集計し直す。
    pub fn refresh_pivot(&mut self, sheet: usize, id: u32) -> Result<()> {
        self.rebuild_pivot(sheet, id, "ピボットテーブルの更新", |_| {})
    }

    /// ピボットテーブルを、書き出したセルごと消す。
    pub fn remove_pivot(&mut self, sheet: usize, id: u32) -> Result<()> {
        let old = self.pivot(sheet, id)?.clone();
        if old.setup.is_none() {
            return refuse(LOCKED);
        }
        let cells = self.non_empty_in_area_except(sheet, old.whole(), Pos::new(0, 0));
        let cells = cells.into_iter().filter(|(at, _)| old.owns(*at));
        let cells = cells.map(|(at, _)| (at, Cell::default())).collect();
        let changes = self.validated_changes(sheet, cells)?;
        let before = self.extras(sheet).clone();
        let mut after = before.clone();
        Arc::make_mut(&mut after.pivots).retain(|pivot| pivot.id != id);
        let (before, after) = (before.into(), after.into());
        let mut edits = vec![Edit::Extras(ExtrasEdit::Sheet { sheet, before, after })];
        if !changes.is_empty() {
            edits.push(Edit::Cells { sheet, changes });
        }
        self.perform_many("ピボットテーブルの削除", edits)
    }

    /// 元の表の今の中身と、書き出してある数が違うか。元の表を読めないときは、その理由。
    pub fn is_pivot_stale(&self, sheet: usize, id: u32) -> Result<bool> {
        Ok(self.pivot_state(sheet, id, &|| false)?.is_stale)
    }

    /// 元の表を1回だけ集計して、列と項目の一覧と、古いかどうかを調べる。
    /// `stop` が真になったら、途中でやめて `Err` を返す。
    pub fn pivot_state(&self, sheet: usize, id: u32, stop: &dyn Fn() -> bool) -> Result<State> {
        let pivot = self.pivot(sheet, id)?;
        let Some(setup) = &pivot.setup else { return refuse(LOCKED) };
        let headers = self.pivot_headers(&setup.source)?;
        let made = self.summarize(setup, stop)?;
        let is_stale = self.differs(sheet, pivot, &made)?;
        Ok(State { headers, report: made.report, is_stale })
    }

    /// 書き出してあるセルが、集計し直した結果と違うか。
    fn differs(&self, sheet: usize, pivot: &Pivot, made: &Made) -> Result<bool> {
        let first = pivot.area.first;
        let size = (pivot.area.last.row - first.row + 1, pivot.area.last.column - first.column + 1);
        if made.size != size || made.report.head != pivot.head {
            return Ok(true);
        }
        // 見出しの呼び名（「行ラベル」など）は、Excel の版や言葉で違うので比べない。
        let mut left = made
            .cells
            .iter()
            .filter(|((row, column), _)| *row >= pivot.head && *column > 0)
            .count();
        for ((row, column), cell) in &made.cells {
            if *row < pivot.head {
                continue;
            }
            let shown = self.value(sheet, Pos::new(first.row + row, first.column + column));
            let same = match (&cell.content, &shown) {
                (Content::Number(a), Value::Number(b)) => {
                    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1e-3)
                }
                (Content::Text(a), Value::Text(b)) => {
                    a == b || (*column == 0 && (a == "総計" || a == "(空白)"))
                }
                (content, shown) => content.plain() == *shown,
            };
            if !same {
                return Ok(true);
            }
        }
        // 消えた組み合わせの数が残っていないか。
        let body = Area {
            first: Pos::new(first.row + pivot.head, first.column + 1),
            last: pivot.area.last,
        };
        for (at, _) in self.non_empty_in_area_except(sheet, body, Pos::new(0, 0)) {
            if self.value(sheet, at) != Value::Empty {
                left = left.wrapping_sub(1);
            }
        }
        Ok(left != 0)
    }

    /// 切り取って貼ると、ピボットテーブルが壊れるなら断る。
    pub(crate) fn check_pivot_move(
        &self,
        (from, moved): (usize, Area),
        (to, target): (usize, Area),
    ) -> Result<()> {
        let locked = |pivot: &Pivot| pivot.setup.is_none() && overlaps(pivot.whole(), moved);
        if self.pivots(from).iter().any(locked) {
            return refuse("このピボットテーブルは動かせません。Excel でだけ直せます");
        }
        let goes = |sheet: usize, pivot: &Pivot| sheet == from && holds(moved, pivot.whole());
        let any = self.pivots(from).iter().any(|pivot| goes(from, pivot));
        let hits = |pivot: &Pivot| !goes(to, pivot) && overlaps(pivot.whole(), target);
        if any && self.pivots(to).iter().any(hits) {
            return refuse("ほかのピボットテーブルと重なります。離れた場所に貼ってください");
        }
        Ok(())
    }

    /// 行や列を入れたり消したりして、ピボットテーブルが壊れるなら断る。
    pub(crate) fn check_pivot_lines(
        &self,
        sheet: usize,
        axis: Axis,
        at: u32,
        delete: Option<u32>,
    ) -> Result<()> {
        for pivot in self.pivots(sheet) {
            let whole = pivot.whole();
            let (first, last) = (axis.of(whole.first), axis.of(whole.last));
            let breaks = match delete {
                None => first < at && at <= last,
                Some(count) => {
                    let end = at.saturating_add(count) - 1;
                    let all = at <= first && last <= end;
                    at <= last && first <= end && !(all && pivot.setup.is_some())
                }
            };
            if breaks {
                return refuse(
                    "ピボットテーブルの途中では、行や列を増やしたり減らしたりできません",
                );
            }
        }
        Ok(())
    }

    /// テーブル `name` を元の表にしているピボットテーブルを、`now` に付け替える。
    /// 直前の操作と一緒に、元に戻せるようにする。
    pub(crate) fn follow_table(&mut self, name: &str, now: &Source) -> Result<()> {
        let mut sheets = Vec::new();
        for sheet in 0..self.sheet_names().count() {
            let before = self.extras(sheet).clone();
            let mut after = [before.clone()];
            move_sources(&mut after, |source| {
                if matches!(source, Source::Table(table) if same_name(table, name)) {
                    *source = now.clone();
                }
            });
            let [mut after] = after;
            if after != before {
                // 部品に書いてある名前も変える。
                for (new, old) in Arc::make_mut(&mut after.pivots).iter_mut().zip(&*before.pivots) {
                    new.edited |= new != old;
                }
                let (before, after) = (before.into(), after.into());
                sheets.push(Edit::Extras(ExtrasEdit::Sheet { sheet, before, after }));
            }
        }
        if let (false, Some(label)) = (sheets.is_empty(), self.undo_label()) {
            self.perform_many(label, sheets)?;
            self.join_last_steps();
        }
        Ok(())
    }

    /// よそから来た付属情報のピボットテーブルを、このブックのものと名前で結び付ける。
    pub fn match_pivots(&self, sheets: &mut [(usize, SheetExtras)]) {
        for (sheet, extras) in sheets {
            if extras.pivots.is_empty() {
                continue;
            }
            let here = self.pivots(*sheet);
            let mut next = here.iter().map(|pivot| pivot.id).max().unwrap_or(0);
            for pivot in Arc::make_mut(&mut extras.pivots) {
                (pivot.id, pivot.origin) =
                    match here.iter().find(|known| same_name(&known.name, &pivot.name)) {
                        Some(known) => (known.id, known.origin.clone()),
                        None => {
                            next += 1;
                            (next, None)
                        }
                    };
            }
        }
    }
}

/// 行か列の挿入と削除に合わせて動かす。途中が変わったものは、ただの表に戻す。
pub(crate) fn move_lines(pivots: &mut Vec<Pivot>, move_area: impl Fn(Area) -> Option<Area>) {
    let size = |area: Area| (area.last.row - area.first.row, area.last.column - area.first.column);
    pivots.retain_mut(|pivot| {
        let whole = pivot.whole();
        let (Some(moved), Some(area)) = (move_area(whole), move_area(pivot.area)) else {
            return false;
        };
        pivot.area = area;
        size(moved) == size(whole)
    });
}

/// 元の表の場所を、シートと行と列の変更に合わせる。
pub(crate) fn move_sources(sheets: &mut [SheetExtras], change: impl Fn(&mut Source)) {
    for extras in sheets.iter_mut().filter(|extras| !extras.pivots.is_empty()) {
        for index in 0..extras.pivots.len() {
            let Some(setup) = &extras.pivots[index].setup else { continue };
            let mut source = setup.source.clone();
            change(&mut source);
            if source != setup.source {
                let setup = Setup { source, ..(**setup).clone() };
                Arc::make_mut(&mut extras.pivots)[index].setup = Some(setup.into());
            }
        }
    }
}

/// 切り取って貼った範囲に丸ごと入っているピボットテーブルと、元の表の場所を動かす。
pub(crate) fn move_pivots(
    sheets: &mut [SheetExtras],
    (from, moved): (usize, Area),
    to: usize,
    names: &[String; 2],
    shift: impl Fn(Area) -> Area,
) {
    // 直せないものは、残した部品の場所を書き直せないので、動かさない。
    let goes = |pivot: &Pivot| pivot.setup.is_some() && holds(moved, pivot.whole());
    let moving: Vec<Pivot> = sheets[from].pivots.iter().filter(|p| goes(p)).cloned().collect();
    if !moving.is_empty() {
        Arc::make_mut(&mut sheets[from].pivots).retain(|p| !goes(p));
        let pivots = Arc::make_mut(&mut sheets[to].pivots);
        for pivot in moving {
            let is_known = pivots.iter().any(|known| known.id == pivot.id);
            let next = pivots.iter().map(|known| known.id).max().unwrap_or(0) + 1;
            let id = if is_known { next } else { pivot.id };
            // 別のシートの部品は使えないので、新しいものとして書く。
            let area = shift(pivot.area);
            pivots.push(Pivot { id, area, edited: true, origin: None, ..pivot });
        }
    }
    let before: Vec<_> = sheets.iter().map(|extras| extras.pivots.clone()).collect();
    move_sources(sheets, |source| {
        if let Source::Area { sheet, area } = source
            && same_name(sheet, &names[0])
            && holds(moved, *area)
        {
            *source = Source::Area { sheet: names[1].clone(), area: shift(*area) };
        }
    });
    // ファイルの部品に書いてある場所も変える。
    for (extras, before) in sheets.iter_mut().zip(before) {
        if extras.pivots != before {
            for (new, old) in Arc::make_mut(&mut extras.pivots).iter_mut().zip(&*before) {
                new.edited |= new != old;
            }
        }
    }
}

/// `sheet` の行と列の変更に合わせて、元の表の場所を直す。
pub(crate) fn moved_source(source: &mut Source, layout: &Layout, sheet: usize, name: &str) {
    if let Source::Area { sheet: from, area } = source
        && same_name(from, name)
    {
        match layout.area(sheet, *area) {
            Some(moved) => *area = moved,
            None => *source = Source::Lost,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    /// A1:D7 に、日付・地域・品名・売上。
    fn book() -> Book {
        let mut book = Book::new();
        let rows = [
            "日付\t地域\t品名\t売上",
            "2024/1/5\t東\tりんご\t100",
            "2024/2/5\t西\tみかん\t200",
            "2025/1/9\t東\tみかん\t300",
            "2025/3/1\t西\tりんご\t400",
            "2025/3/2\t東\tりんご\t50",
            "2025/3/3\t\tりんご\t7",
        ];
        for (row, text) in (1..).zip(rows) {
            for (column, text) in (1..).zip(text.split('\t')) {
                let at = Pos::new(row, column);
                match text.split('/').map(|part| part.parse().ok()).collect::<Option<Vec<i64>>>() {
                    Some(day) if day.len() == 3 => {
                        let serial = crate::date::serial(day[0], day[1], day[2]).unwrap();
                        let content = Content::Number(serial as f64);
                        let cell = Cell { content, format: Some("yyyy/m/d".into()) };
                        book.set_cells(0, "日付", vec![(at, cell)]).unwrap();
                    }
                    _ => book.type_text(0, at, text).unwrap(),
                }
            }
        }
        book
    }

    fn source(book: &Book) -> Source {
        book.read_pivot_source("A1:D7", 0).unwrap()
    }

    fn setup(book: &Book, rows: &[&str], columns: &[&str]) -> Setup {
        let mut setup = Setup::new(source(book));
        let field = |name: &&str| match name.split_once(':') {
            Some((name, "年")) => Field::new(name, Part::Year),
            Some((name, _)) => Field::new(name, Part::Month),
            None => Field::new(name, Part::Whole),
        };
        setup.rows = rows.iter().map(field).collect();
        setup.columns = columns.iter().map(field).collect();
        setup.values = vec![Measure::new("売上", Summary::Sum)];
        setup
    }

    fn shown(book: &Book, sheet: usize) -> String {
        let mut lines = Vec::new();
        book.visit_rows(sheet, |row, used| {
            while (lines.len() as u32) < row {
                lines.push(String::new());
            }
            let last = used.last().map_or(0, |item| item.column);
            let texts: Vec<String> = (1..=last)
                .map(|column| {
                    let at = Pos::new(row, column);
                    let format = book.cell(sheet, at).format;
                    crate::format::display(&book.value(sheet, at), format.as_deref())
                })
                .collect();
            lines[row as usize - 1] = texts.join("|");
            true
        });
        lines.join("\n")
    }

    #[test]
    fn rows_and_columns_are_summed() {
        let mut book = book();
        let setup = setup(&book, &["地域", "品名"], &["日付:年"]);
        let (sheet, id) = book.add_pivot(None, setup).unwrap();
        assert_eq!(
            shown(&book, sheet),
            "合計 / 売上|列ラベル\n行ラベル|2024年|2025年|総計\n\
             東|100|350|450\nみかん||300|300\nりんご|100|50|150\n\
             西|200|400|600\nみかん|200||200\nりんご||400|400\n\
             (空白)||7|7\nりんご||7|7\n総計|300|757|1057"
        );
        assert_eq!(book.style(sheet).get(at("A4")).indent, 1);
        assert!(!book.is_pivot_stale(sheet, id).unwrap());

        // 1回で、シートごと元に戻る。
        assert_eq!(book.undo().unwrap(), Some("ピボットテーブルの作成"));
        assert_eq!(book.sheet_names().count(), 1);
        assert_eq!(book.redo().unwrap(), Some("ピボットテーブルの作成"));
        assert_eq!(book.pivots(sheet).len(), 1);
    }

    #[test]
    fn every_summary_and_total_can_be_chosen() {
        let mut book = book();
        let mut wanted = setup(&book, &["地域"], &[]);
        wanted.values = Summary::ALL.map(|summary| Measure::new("売上", summary)).to_vec();
        wanted.total_row = false;
        let (sheet, id) = book.add_pivot(None, wanted).unwrap();
        assert_eq!(
            shown(&book, sheet),
            "行ラベル|合計 / 売上|個数 / 売上|平均 / 売上|最大 / 売上|最小 / 売上\n\
             東|450|3|150|300|50\n西|600|2|300|400|200\n(空白)|7|1|7|7|7"
        );
        book.change_pivot(sheet, id, |setup| {
            setup.values.truncate(2);
            setup.columns = vec![Field::new("日付", Part::Year), Field::new("日付", Part::Month)];
            setup.filters = vec![Field::new("品名", Part::Whole)];
            setup.filters[0].hidden = vec![Item::Text("みかん".into())];
            setup.rows[0].hidden = vec![Item::Blank];
            setup.total_column = false;
        })
        .unwrap();
        assert_eq!(
            shown(&book, sheet),
            "品名|りんご\n\n|列ラベル\n|2024年||2024年 合計 / 売上|2024年 個数 / 売上|2025年||2025年 合計 / 売上\
             |2025年 個数 / 売上\n|1月||||3月\n\
             行ラベル|合計 / 売上|個数 / 売上|||合計 / 売上|個数 / 売上\n東|100|1|100|1|50|1|50|1\n西|||||400|1|400|1"
        );
        book.change_pivot(sheet, id, |setup| setup.subtotals = false).unwrap();
        assert_eq!(book.pivots(sheet)[0].whole().to_string(), "A1:E8");
        book.remove_pivot(sheet, id).unwrap();
        assert_eq!(shown(&book, sheet), "");
    }

    #[test]
    fn changes_in_the_source_are_noticed() {
        let mut book = book();
        let (sheet, id) = book.add_pivot(None, setup(&book, &["地域"], &[])).unwrap();
        book.insert(0, Axis::Rows, 1, 2).unwrap();
        book.rename_sheet(0, "売上 表").unwrap();
        assert!(!book.is_pivot_stale(sheet, id).unwrap());
        let now = book.pivots(sheet)[0].setup.as_ref().unwrap().source.clone();
        assert_eq!(Book::pivot_source_text(&now), "'売上 表'!A3:D9");
        assert_eq!(book.read_pivot_source("'売上 表'!A3:D9", sheet).unwrap(), now);

        book.type_text(0, at("D4"), "101").unwrap();
        assert!(book.is_pivot_stale(sheet, id).unwrap());
        book.refresh_pivot(sheet, id).unwrap();
        assert_eq!(book.value(sheet, at("B2")), Value::Number(451.));
        // 同じ合計のまま組み合わせが消えても気づく。
        book.type_text(0, at("D9"), "").unwrap();
        assert!(book.is_pivot_stale(sheet, id).unwrap());

        book.delete_sheet(0).unwrap();
        assert!(book.refresh_pivot(0, id).is_err());
        assert_eq!(book.value(0, at("B2")), Value::Number(451.));
    }

    #[test]
    fn nothing_is_overwritten_or_broken() {
        let mut book = book();
        book.type_text(0, at("G4"), "大事").unwrap();
        let wanted = setup(&book, &["地域"], &[]);
        let refused = book.add_pivot(Some((0, at("F1"))), wanted.clone());
        assert!(refused.unwrap_err().to_string().contains("G4"));
        assert!(book.add_pivot(Some((0, at("C1"))), wanted.clone()).is_err());
        let (_, id) = book.add_pivot(Some((0, at("F10"))), wanted).unwrap();
        assert!(book.insert(0, Axis::Rows, 12, 1).is_err());
        assert!(book.delete(0, Axis::Columns, 7, 1).is_err());
        book.insert(0, Axis::Rows, 10, 1).unwrap();
        assert_eq!(book.pivots(0)[0].area.to_string(), "F11:G15");
        book.delete(0, Axis::Rows, 11, 5).unwrap();
        assert!(book.pivots(0).is_empty());
        book.undo().unwrap();
        assert_eq!(book.pivots(0)[0].id, id);

        for bad in [
            setup(&book, &[], &["地域"]),
            setup(&book, &["地域"], &["地域"]),
            setup(&book, &["日付", "日付:年"], &[]),
            setup(&book, &["地域:年"], &[]),
            setup(&book, &["ない"], &[]),
        ] {
            assert!(book.add_pivot(None, bad).is_err());
        }
        assert_eq!(book.sheet_names().count(), 1);
    }

    #[test]
    fn notes_beside_the_filters_are_kept() {
        let mut book = book();
        let mut wanted = setup(&book, &["地域"], &["品名"]);
        wanted.filters = vec![Field::new("日付", Part::Year)];
        let (sheet, id) = book.add_pivot(None, wanted).unwrap();
        let area = book.pivots(sheet)[0].area;
        assert_eq!(area.first, at("A3"));
        for text in ["C1", "A2"] {
            book.type_text(sheet, at(text), "メモ").unwrap();
        }
        book.refresh_pivot(sheet, id).unwrap();
        // 絞り込みをやめると、メモのある行に出ることになるので断る。
        assert!(book.change_pivot(sheet, id, |setup| setup.filters.clear()).is_err());
        book.remove_pivot(sheet, id).unwrap();
        for text in ["C1", "A2"] {
            assert_eq!(book.value(sheet, at(text)), Value::Text("メモ".into()), "{text}");
        }
        assert_eq!(book.value(sheet, at("A1")), Value::Empty);
    }

    #[test]
    fn moved_pivots_do_not_overlap() {
        let mut book = book();
        let wanted = setup(&book, &["地域"], &[]);
        let (sheet, _) = book.add_pivot(None, wanted.clone()).unwrap();
        book.add_pivot(Some((sheet, at("F1"))), wanted).unwrap();
        let area = book.pivots(sheet)[0].area;
        assert!(book.move_cells(sheet, area, sheet, at("E1")).is_err());
        book.move_cells(sheet, area, sheet, at("A20")).unwrap();
        assert!(book.pivots(sheet).iter().any(|pivot| pivot.area.first == at("A20")));
    }

    #[test]
    fn tables_can_be_the_source() {
        let mut book = book();
        let table = book.add_table(0, Area::parse("A1:D7").unwrap(), true).unwrap();
        let wanted = book.suggest_pivot(book.read_pivot_source("テーブル1", 0).unwrap()).unwrap();
        assert_eq!(
            (wanted.rows[0].name.as_str(), wanted.values[0].name.as_str()),
            ("地域", "売上")
        );
        let (sheet, id) = book.add_pivot(None, wanted).unwrap();
        book.rename_table(0, table, "売上表").unwrap();
        book.type_text(0, at("B8"), "東").unwrap();
        book.type_text(0, at("D8"), "1").unwrap();
        book.refresh_pivot(sheet, id).unwrap();
        assert_eq!(book.value(sheet, at("B2")), Value::Number(451.));
        book.remove_table(0, table).unwrap();
        let source = &book.pivots(sheet)[0].setup.as_ref().unwrap().source;
        assert_eq!(Book::pivot_source_text(source), "Sheet1!A1:D8");
        book.undo().unwrap();
        assert_eq!(book.tables(0).len(), 1);
        let source = &book.pivots(sheet)[0].setup.as_ref().unwrap().source;
        assert_eq!(*source, Source::Table("売上表".into()));
    }
}
