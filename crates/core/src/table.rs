//! テーブル（Excel の「テーブルとして書式設定」）。範囲、見出し、集計行、見た目。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::address::{Axis, MAX_COLUMNS, MAX_ROWS, Pos};
use crate::book::{Book, Cell, EditError, Result, same_name};
use crate::extras::{BookSnapshot, ExtrasEdit, SheetExtras};
use crate::filter::Filter;
use crate::history::{Change, Edit};
use crate::layout::Area;
use crate::names::check_name;
use crate::pivot::Source;
use crate::refs::{Line, rewrite, translate};
use crate::structured::{TableRef, areas, with_table_name};
use crate::style::{Border, BorderKind, CellStyle, Color};
use crate::value::{Content, Value};

/// 初めに付ける見た目。
pub const DEFAULT_STYLE: &str = "TableStyleMedium2";

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    /// ブックの中で重ならない番号。使い回さない。
    pub id: u32,
    pub name: String,
    /// 見出しと集計行を含む範囲。
    pub area: Area,
    pub header: bool,
    pub totals: bool,
    /// Excel の見た目の名前。`None` なら、見た目を付けない。
    pub style: Option<String>,
    pub row_stripes: bool,
    pub column_stripes: bool,
    pub first_column: bool,
    pub last_column: bool,
    /// ファイルにあった部品の名前。新しく作ったものでは `None`。
    pub origin: Option<String>,
}

impl Table {
    pub fn new(id: u32, name: String, area: Area) -> Self {
        Self {
            id,
            name,
            area,
            header: true,
            totals: false,
            style: Some(DEFAULT_STYLE.to_owned()),
            row_stripes: true,
            column_stripes: false,
            first_column: false,
            last_column: false,
            origin: None,
        }
    }

    /// 見出しと集計行を除いた範囲。
    pub fn body(&self) -> Area {
        let mut area = self.area;
        area.first.row += u32::from(self.header);
        area.last.row -= u32::from(self.totals);
        area
    }

    /// フィルターと並べ替えの対象。集計行を除く。
    pub fn filter_area(&self) -> Area {
        let mut area = self.area;
        area.last.row -= u32::from(self.totals);
        area
    }

    /// ファイルの中での場所と番号を除いた写し。
    pub(crate) fn without_origin(&self) -> Self {
        Self { id: 0, origin: None, ..self.clone() }
    }

    fn is_sound(&self) -> bool {
        let rows = 1 + u32::from(self.header) + u32::from(self.totals);
        self.area.last.row + 1 >= self.area.first.row + rows
    }
}

pub(crate) fn overlaps(a: Area, b: Area) -> bool {
    a.first.row <= b.last.row
        && b.first.row <= a.last.row
        && a.first.column <= b.last.column
        && b.first.column <= a.last.column
}

pub(crate) fn holds(outer: Area, inner: Area) -> bool {
    outer.contains(inner.first) && outer.contains(inner.last)
}

fn span(area: &mut Area, axis: Axis) -> (&mut u32, &mut u32) {
    match axis {
        Axis::Rows => (&mut area.first.row, &mut area.last.row),
        Axis::Columns => (&mut area.first.column, &mut area.last.column),
    }
}

pub(crate) fn insert_lines(tables: &mut Vec<Table>, axis: Axis, at: u32, count: u32) {
    tables.retain_mut(|table| {
        let (first, last) = span(&mut table.area, axis);
        if *first >= at {
            *first += count;
        }
        if *last >= at {
            *last += count;
        }
        *last <= axis.limit()
    });
}

pub(crate) fn delete_lines(tables: &mut Vec<Table>, axis: Axis, at: u32, count: u32) {
    let end = at.saturating_add(count);
    let gone = |line: u32| (at..end).contains(&line);
    tables.retain_mut(|table| {
        let (header, totals) = (table.header, table.totals);
        let (first, last) = span(&mut table.area, axis);
        let (start, stop) = (*first, *last);
        if axis == Axis::Rows {
            // 見出しが消えたテーブルは、ただの表に戻す。
            if header && gone(start) {
                return false;
            }
            table.totals = totals && !gone(stop);
        }
        let left = stop + 1 - start - end.min(stop + 1).saturating_sub(at.max(start));
        if left == 0 {
            return false;
        }
        *first = if start < at { start } else { start.saturating_sub(count).max(at) };
        *last = *first + left - 1;
        table.is_sound()
    });
}

/// テーブルの見た目が、1つのセルに付けるもの。セル自身の書式のほうが優先する。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub fill: Option<Color>,
    pub text: Option<Color>,
    pub bold: bool,
    pub top: Option<Color>,
    pub bottom: Option<Color>,
}

/// 標準の配色の、黒と6つの強調の色。
const ACCENTS: [Color; 7] = [
    Color::new(0x00, 0x00, 0x00),
    Color::new(0x44, 0x72, 0xC4),
    Color::new(0xED, 0x7D, 0x31),
    Color::new(0xA5, 0xA5, 0xA5),
    Color::new(0xFF, 0xC0, 0x00),
    Color::new(0x5B, 0x9B, 0xD5),
    Color::new(0x70, 0xAD, 0x47),
];

/// 白に近づける。`part` は、残す色の割合。
fn tint(color: Color, part: f32) -> Color {
    // 黒は、そのまま薄めると濃すぎるので、Excel と同じ灰色にする。
    let part = if color == Color::BLACK { part * 0.75 } else { part };
    let mix = |value: u8| (255. - (255. - f32::from(value)) * part).round() as u8;
    Color::new(mix(color.r), mix(color.g), mix(color.b))
}

fn shade(color: Color, part: f32) -> Color {
    let mix = |value: u8| (f32::from(value) * part).round() as u8;
    Color::new(mix(color.r), mix(color.g), mix(color.b))
}

/// 見た目の名前を、濃さの種類・組・色に分ける。
fn read_style(name: &str) -> Option<(char, u32, Color)> {
    let rest = name.strip_prefix("TableStyle")?;
    let digits = rest.find(|c: char| c.is_ascii_digit())?;
    let number: u32 = rest[digits..].parse().ok()?;
    let number = number.checked_sub(1)?;
    let kind = match &rest[..digits] {
        "Light" => 'L',
        "Medium" => 'M',
        "Dark" => 'D',
        _ => return None,
    };
    Some((kind, number / 7, ACCENTS[(number % 7) as usize]))
}

/// セルの見た目。テーブルの外と、知らない見た目では、何も付けない。
pub fn look(table: &Table, at: Pos) -> Look {
    let mut look = Look::default();
    let Some((kind, group, color)) = table.style.as_deref().and_then(read_style) else {
        return look;
    };
    if !table.area.contains(at) {
        return look;
    }
    let body = table.body();
    let is_head = table.header && at.row == table.area.first.row;
    let is_total = table.totals && at.row == table.area.last.row;
    let edge = (at.column == body.first.column && table.first_column)
        || (at.column == body.last.column && table.last_column);
    look.bold = is_head || is_total || edge;
    let striped = !is_head
        && !is_total
        && ((table.row_stripes && (at.row - body.first.row).is_multiple_of(2))
            || (table.column_stripes && (at.column - body.first.column).is_multiple_of(2)));
    let filled_head = match (kind, group) {
        ('L', 1) => Some(color),
        ('L', _) | ('M', 3) => None,
        ('D', 0) => Some(Color::BLACK),
        ('D', _) => Some(shade(color, 0.75)),
        _ => Some(color),
    };
    let (plain, stripe) = match (kind, group) {
        ('L', 1) => (None, None),
        ('L', _) | ('M', 0) => (None, Some(tint(color, 0.2))),
        ('M', 2) => (None, Some(Color::new(0xD9, 0xD9, 0xD9))),
        ('M', _) => (Some(tint(color, 0.2)), Some(tint(color, 0.4))),
        ('D', 0) => (Some(shade(color, 0.75)), Some(shade(color, 0.5))),
        _ => (Some(tint(color, 0.2)), Some(tint(color, 0.4))),
    };
    if is_head && let Some(fill) = filled_head {
        look.fill = Some(fill);
        look.text = Some(Color::WHITE);
    } else {
        look.fill = if striped { stripe } else { plain };
        // 薄い塗りの上の文字は、暗い画面でも黒にして読めるようにする。
        look.text = look.fill.map(|_| Color::BLACK);
        if (kind, group) == ('D', 0) {
            look.text = Some(Color::WHITE);
        }
    }
    let line = if matches!((kind, group), ('M', 0)) { tint(color, 0.6) } else { color };
    if at.row == table.area.first.row {
        look.top = Some(line);
    }
    if is_total {
        look.top = Some(color);
    }
    let between = matches!((kind, group), ('L', 1 | 2) | ('M', 0));
    if is_head || at.row == table.area.last.row || between {
        look.bottom = Some(line);
    }
    look
}

/// セルの書式に、テーブルの見た目を下敷きとして重ねる。
pub fn styled(style: &CellStyle, look: &Look) -> CellStyle {
    let mut out = style.clone();
    if style.fill.is_none() {
        out.fill = look.fill;
        out.text_color = style.text_color.or(look.text);
    }
    out.bold |= look.bold;
    let line = |own: Border, color: Option<Color>| match color {
        Some(_) if own.kind == BorderKind::None => Border { kind: BorderKind::Thin, color },
        _ => own,
    };
    out.borders.top = line(style.borders.top, look.top);
    out.borders.bottom = line(style.borders.bottom, look.bottom);
    out
}

/// 集計行の計算。`SUBTOTAL` の、隠れた行を除く番号。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Total {
    Average,
    Count,
    Numbers,
    Max,
    Min,
    Sum,
}

impl Total {
    pub const ALL: [Self; 6] =
        [Self::Sum, Self::Average, Self::Count, Self::Numbers, Self::Max, Self::Min];

    pub fn name(self) -> &'static str {
        match self {
            Self::Average => "平均",
            Self::Count => "個数",
            Self::Numbers => "数値の個数",
            Self::Max => "最大",
            Self::Min => "最小",
            Self::Sum => "合計",
        }
    }

    pub fn number(self) -> u32 {
        match self {
            Self::Average => 101,
            Self::Numbers => 102,
            Self::Count => 103,
            Self::Max => 104,
            Self::Min => 105,
            Self::Sum => 109,
        }
    }

    /// ファイルでの名前。
    pub fn key(self) -> &'static str {
        match self {
            Self::Average => "average",
            Self::Count => "count",
            Self::Numbers => "countNums",
            Self::Max => "max",
            Self::Min => "min",
            Self::Sum => "sum",
        }
    }
}

impl Book {
    pub fn tables(&self, sheet: usize) -> &[Table] {
        &self.extras(sheet).tables
    }

    pub fn table_at(&self, sheet: usize, at: Pos) -> Option<&Table> {
        self.tables(sheet).iter().find(|table| table.area.contains(at))
    }

    fn table(&self, sheet: usize, id: u32) -> Result<&Table> {
        let found = self.tables(sheet).iter().find(|table| table.id == id);
        found.ok_or(EditError::Table("テーブルがありません"))
    }

    pub(crate) fn all_tables(&self) -> impl Iterator<Item = (usize, &Table)> {
        (0..self.sheets.len()).flat_map(|sheet| self.tables(sheet).iter().map(move |t| (sheet, t)))
    }

    /// 列の名前。見出しの文字から作り、空なら番号を付け、同じなら変える。
    pub fn table_columns(&self, sheet: usize, table: &Table) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for column in table.area.first.column..=table.area.last.column {
            let at = Pos::new(table.area.first.row, column);
            let shown = if table.header { self.header_text(sheet, at) } else { String::new() };
            let taken = |name: &str| found.iter().any(|known| same_name(known, name));
            let name = if shown.is_empty() || taken(&shown) {
                let stem = if shown.is_empty() { "列" } else { &shown };
                let mut names = (1..).map(|number| format!("{stem}{number}"));
                names.find(|name| !taken(name)).unwrap_or_default()
            } else {
                shown
            };
            found.push(name);
        }
        found
    }

    fn header_text(&self, sheet: usize, at: Pos) -> String {
        match self.value(sheet, at) {
            Value::Text(text) => text,
            value => crate::format::display(&value, self.cell(sheet, at).format.as_deref()),
        }
    }

    /// 参照を読むための、今のテーブルすべて。
    pub fn table_refs(&self) -> Vec<TableRef> {
        let refs = self.all_tables().map(|(sheet, table)| TableRef {
            name: table.name.clone(),
            sheet,
            sheet_name: self.sheets[sheet].name.clone(),
            area: table.area,
            header: table.header,
            totals: table.totals,
            columns: self.table_columns(sheet, table),
        });
        refs.collect()
    }

    /// 打った数式の中の「表[列]」を、セルの番地に直す。
    pub(crate) fn read_table_refs(&self, sheet: usize, at: Pos, text: &str) -> String {
        if !text.starts_with('=') || self.all_tables().next().is_none() {
            return text.to_owned();
        }
        let refs = self.table_refs();
        match self.table_at(sheet, at) {
            Some(table) if text.contains('[') => {
                areas(&with_table_name(text, &table.name), &refs, sheet, at)
            }
            _ => areas(text, &refs, sheet, at),
        }
    }

    fn check_table_name(&self, name: &str, except: Option<u32>) -> Result<()> {
        check_name(name).map_err(EditError::Table)?;
        let used = self.all_tables().any(|(_, t)| Some(t.id) != except && same_name(&t.name, name))
            || self.names.iter().any(|known| same_name(&known.name, name));
        if used { Err(EditError::Table("同じ名前がすでにあります")) } else { Ok(()) }
    }

    fn check_table_area(&self, sheet: usize, area: Area, except: Option<u32>) -> Result<()> {
        if self.tables(sheet).iter().any(|t| Some(t.id) != except && overlaps(t.area, area)) {
            return Err(EditError::Table("ほかのテーブルと重なります"));
        }
        if self.merges(sheet).all().iter().any(|merge| overlaps(*merge, area)) {
            return Err(EditError::Table("結合したセルがあります。先に結合を解除してください"));
        }
        let filter = self.filter(sheet).map(Filter::area);
        let own = except.and_then(|id| self.table(sheet, id).ok()).map(Table::filter_area);
        if filter
            .is_some_and(|filter| overlaps(filter, area) && Some(filter) != own && filter != area)
        {
            return Err(EditError::Table("フィルターと重なります。先にフィルターを外してください"));
        }
        Ok(())
    }

    /// 範囲をテーブルにする。`header` が偽なら、見出しのないテーブルにする。
    pub fn add_table(&mut self, sheet: usize, area: Area, header: bool) -> Result<u32> {
        self.data(sheet)?;
        let mut area = Area {
            first: Pos::new(area.first.row.max(1), area.first.column.max(1)),
            last: Pos::new(area.last.row.min(MAX_ROWS), area.last.column.min(MAX_COLUMNS)),
        };
        // 見出しだけなら、下に1行を足す。
        if header && area.first.row == area.last.row {
            area.last.row += 1;
        }
        if area.last.row > MAX_ROWS || area.last.row < area.first.row {
            return Err(EditError::OutOfRange);
        }
        self.check_table_area(sheet, area, None)?;
        let id = self.all_tables().map(|(_, table)| table.id).max().unwrap_or(0) + 1;
        let id = id.max(self.next_table);
        let name = (1..).map(|number| format!("テーブル{number}"));
        let name = name.into_iter().find(|name| self.check_table_name(name, None).is_ok());
        let mut table = Table::new(id, name.unwrap_or_default(), area);
        table.header = header;
        let cells = self.header_changes(sheet, &table);
        self.next_table = id + 1;
        self.change_tables(sheet, "テーブルの作成", cells, |tables| tables.push(table))?;
        Ok(id)
    }

    /// 見出しを、列の名前どおりの文字にするための変更。
    fn header_changes(&self, sheet: usize, table: &Table) -> Vec<(Pos, Cell)> {
        if !table.header {
            return Vec::new();
        }
        let names = self.table_columns(sheet, table);
        let places = (table.area.first.column..).map(|c| Pos::new(table.area.first.row, c));
        let changes = names.into_iter().zip(places).filter_map(|(name, at)| {
            let mut cell = self.cell(sheet, at);
            if matches!(&cell.content, Content::Text(text) if *text == name) {
                return None;
            }
            cell.content = Content::Text(name);
            Some((at, cell))
        });
        changes.collect()
    }

    fn change_tables(
        &mut self,
        sheet: usize,
        label: &'static str,
        cells: Vec<(Pos, Cell)>,
        change: impl FnOnce(&mut Vec<Table>),
    ) -> Result<()> {
        let before = self.extras(sheet).clone();
        let mut after = before.clone();
        change(Arc::make_mut(&mut after.tables));
        let changes = self.validated_changes(sheet, cells)?;
        let mut edits = Vec::new();
        if after != before {
            let (before, after) = (before.into(), after.into());
            edits.push(Edit::Extras(ExtrasEdit::Sheet { sheet, before, after }));
        }
        if !changes.is_empty() {
            edits.push(Edit::Cells { sheet, changes });
        }
        if edits.is_empty() { Ok(()) } else { self.perform_many(label, edits) }
    }

    fn swap_table(
        &mut self,
        sheet: usize,
        label: &'static str,
        cells: Vec<(Pos, Cell)>,
        table: Table,
    ) -> Result<()> {
        self.change_tables(sheet, label, cells, |tables| {
            if let Some(old) = tables.iter_mut().find(|old| old.id == table.id) {
                *old = table;
            }
        })
    }

    pub fn rename_table(&mut self, sheet: usize, id: u32, name: &str) -> Result<()> {
        self.check_table_name(name, Some(id))?;
        let table = Table { name: name.to_owned(), ..self.table(sheet, id)?.clone() };
        let old = self.table(sheet, id)?.name.clone();
        self.swap_table(sheet, "テーブルの名前の変更", Vec::new(), table)?;
        self.follow_table(&old, &Source::Table(name.to_owned()))
    }

    /// 縞模様などの見た目を変える。範囲と名前は変えない。
    pub fn style_table(
        &mut self,
        sheet: usize,
        id: u32,
        change: impl FnOnce(&mut Table),
    ) -> Result<()> {
        let old = self.table(sheet, id)?.clone();
        let mut new = old.clone();
        change(&mut new);
        let new = Table { area: old.area, name: old.name, header: old.header, ..new };
        let new = Table { totals: old.totals, id, origin: old.origin, ..new };
        self.swap_table(sheet, "テーブルの見た目の変更", Vec::new(), new)
    }

    /// 見出しの行を、テーブルに含めるか。外しても、セルの文字は残す。
    pub fn set_table_header(&mut self, sheet: usize, id: u32, on: bool) -> Result<()> {
        let mut table = self.table(sheet, id)?.clone();
        if table.header == on {
            return Ok(());
        }
        let filtered = self.filter(sheet).is_some_and(|f| f.area() == table.filter_area());
        if !on && filtered {
            return Err(EditError::Table("先にフィルターを外してください"));
        }
        table.header = on;
        if on {
            if table.area.first.row == 1 {
                return Err(EditError::Table(
                    "見出しを置く行がありません。上に行を挿入してください",
                ));
            }
            table.area.first.row -= 1;
            self.check_table_area(sheet, table.area, Some(id))?;
            // 見出しは文字になるので、数や数式があれば失われる。
            let row = table.area.first.row;
            let mut above = (table.area.first.column..=table.area.last.column)
                .map(|column| self.cell(sheet, Pos::new(row, column)).content);
            if !above.all(|content| matches!(content, Content::Empty | Content::Text(_))) {
                return Err(EditError::Table(
                    "すぐ上の行に数や数式があります。上に行を挿入してください",
                ));
            }
        } else {
            table.area.first.row += 1;
        }
        let cells = self.header_changes(sheet, &table);
        self.swap_table(sheet, "テーブルの見出しの変更", cells, table)
    }

    /// 集計行を出すか、消す。
    pub fn set_table_totals(&mut self, sheet: usize, id: u32, on: bool) -> Result<()> {
        let mut table = self.table(sheet, id)?.clone();
        if table.totals == on {
            return Ok(());
        }
        let Area { first, last } = table.area;
        let row =
            |row| Area { first: Pos::new(row, first.column), last: Pos::new(row, last.column) };
        let mut cells = Vec::new();
        if on {
            let below = row(last.row + 1);
            if last.row == MAX_ROWS || !self.is_blank(sheet, below) {
                return Err(EditError::Table("集計行を出すには、すぐ下の行を空けてください"));
            }
            self.check_table_area(sheet, below, Some(id))?;
            if first.column < last.column {
                cells.push((below.first, Content::Text("集計".to_owned()).into()));
            }
            let sum = self.is_numeric(sheet, table.body(), last.column);
            let total = if sum { Total::Sum } else { Total::Count };
            cells.push((below.last, self.total_cell(sheet, &table, last.column, total)));
            table.area.last.row += 1;
        } else {
            let old = self.non_empty_in_area_except(sheet, row(last.row), Pos::new(0, 0));
            cells.extend(
                old.into_iter()
                    .map(|(at, cell)| (at, Cell { content: Content::Empty, format: cell.format })),
            );
            table.area.last.row -= 1;
        }
        table.totals = on;
        self.swap_table(sheet, "集計行の変更", cells, table)
    }

    fn is_numeric(&self, sheet: usize, body: Area, column: u32) -> bool {
        let rows = body.first.row..=body.last.row.min(body.first.row + 999);
        let mut values = rows.map(|row| self.value(sheet, Pos::new(row, column)));
        values.any(|value| matches!(value, Value::Number(_)))
    }

    fn total_cell(&self, sheet: usize, table: &Table, column: u32, total: Total) -> Cell {
        let body = table.body();
        let area =
            Area { first: Pos::new(body.first.row, column), last: Pos::new(body.last.row, column) };
        let format = match total {
            Total::Count | Total::Numbers => None,
            _ => self.cell(sheet, area.last).format,
        };
        let content = Content::Formula(format!("=SUBTOTAL({},{area})", total.number()));
        Cell { content, format }
    }

    /// 集計行の1つの列の計算を決める。`None` なら空にする。
    pub fn set_table_total(
        &mut self,
        sheet: usize,
        id: u32,
        column: u32,
        total: Option<Total>,
    ) -> Result<()> {
        let table = self.table(sheet, id)?;
        let at = Pos::new(table.area.last.row, column);
        if !table.totals || !table.area.contains(at) {
            return Err(EditError::OutOfRange);
        }
        let cell = match total {
            Some(total) => self.total_cell(sheet, table, column, total),
            None => Cell { content: Content::Empty, format: None },
        };
        self.set_cells(sheet, "集計の変更", vec![(at, cell)])
    }

    /// 集計行の列が、どの計算か。
    pub fn table_total(&self, sheet: usize, table: &Table, column: u32) -> Option<Total> {
        let at = Pos::new(table.area.last.row, column);
        let text = self.formula(sheet, at).filter(|_| table.totals)?;
        Total::ALL.into_iter().find(|total| {
            let wanted = self.total_cell(sheet, table, column, *total).content;
            matches!(wanted, Content::Formula(wanted) if wanted == text.replace('$', ""))
        })
    }

    pub fn resize_table(&mut self, sheet: usize, id: u32, area: Area) -> Result<()> {
        let old = self.table(sheet, id)?.clone();
        if area == old.area {
            return Ok(());
        }
        if area.first.row != old.area.first.row {
            return Err(EditError::Table("上端の行は変えられません"));
        }
        if !overlaps(area, old.area) {
            return Err(EditError::Table("今の範囲と重なるように選んでください"));
        }
        if old.totals && area.last.row != old.area.last.row {
            return Err(EditError::Table("行の数を変えるには、先に集計行を消してください"));
        }
        let table = Table { area, ..old.clone() };
        if !table.is_sound() {
            return Err(EditError::Table("データの行が1行以上要ります"));
        }
        self.check_table_area(sheet, area, Some(id))?;
        let cells = self.header_changes(sheet, &table);
        let edits = self.stretch_edits(sheet, &old, &table, cells)?;
        self.perform_many("テーブルの範囲の変更", edits)
    }

    /// テーブルをやめて、ただの表に戻す。中身と、セルに付けた書式は残す。
    pub fn remove_table(&mut self, sheet: usize, id: u32) -> Result<()> {
        let table = self.table(sheet, id)?.clone();
        self.change_tables(sheet, "テーブルの解除", Vec::new(), |tables| {
            tables.retain(|table| table.id != id);
        })?;
        let from = self.data(sheet)?.name.clone();
        self.follow_table(&table.name, &Source::Area { sheet: from, area: table.filter_area() })
    }

    /// ほかのブックから移すテーブルを、このブックのファイルにあるテーブルと名前で対応させる。
    /// 新しく足すテーブルの名前が重なるときは、番号を付けて分ける。
    pub fn match_tables(&self, sheets: &mut [(usize, SheetExtras)]) {
        let lower = |name: &str| name.to_lowercase();
        let mut taken: HashSet<String> = self.all_tables().map(|(_, t)| lower(&t.name)).collect();
        taken.extend(self.names.iter().map(|known| lower(&known.name)));
        let coming = sheets.iter().flat_map(|(_, extras)| extras.tables.iter());
        let coming: HashSet<String> = coming.map(|table| lower(&table.name)).collect();
        let mut next = self.all_tables().map(|(_, table)| table.id).max().unwrap_or(0);
        for (sheet, extras) in sheets {
            if extras.tables.is_empty() {
                continue;
            }
            for table in Arc::make_mut(&mut extras.tables) {
                let here = self.tables(*sheet).iter();
                // ファイルにあったテーブルなら、ほかのシートへ動かしたものも同じとみなす。
                let from_file = table.origin.is_some();
                let moved = self.all_tables().map(|(_, known)| known).filter(|_| from_file);
                let mut known = here.chain(moved);
                if let Some(known) = known.find(|known| same_name(&known.name, &table.name)) {
                    (table.id, table.origin) = (known.id, known.origin.clone());
                    continue;
                }
                next += 1;
                (table.id, table.origin) = (next, None);
                if taken.contains(&lower(&table.name)) {
                    let free = |name: &String| {
                        let name = lower(name);
                        !taken.contains(&name) && !coming.contains(&name)
                    };
                    let mut names = (2..).map(|number| format!("{}_{number}", table.name));
                    table.name = names.find(free).unwrap_or_default();
                }
                taken.insert(lower(&table.name));
            }
        }
    }

    pub(crate) fn is_blank(&self, sheet: usize, area: Area) -> bool {
        let mut blank = true;
        self.visit_rows_in(sheet, area.first.row..area.last.row + 1, |_, used| {
            let mut inside = used
                .iter()
                .filter(|used| (area.first.column..=area.last.column).contains(&used.column));
            blank = inside.all(|used| used.cell.content == Content::Empty && used.result.is_none());
            blank
        });
        blank
    }

    // ---- 広がり ----

    /// 打った・貼ったセルを入れる。テーブルのすぐ下かすぐ右なら、テーブルを広げる。
    pub fn enter_cells(
        &mut self,
        sheet: usize,
        label: &'static str,
        cells: Vec<(Pos, Cell)>,
    ) -> Result<()> {
        let Some((old, new)) = self.growth(sheet, &cells) else {
            return self.set_cells(sheet, label, cells);
        };
        let edits = self.stretch_edits(sheet, &old, &new, cells)?;
        self.perform_many(label, edits)
    }

    fn growth(&self, sheet: usize, cells: &[(Pos, Cell)]) -> Option<(Table, Table)> {
        let written = || cells.iter().filter(|(_, cell)| cell.content != Content::Empty);
        for table in self.tables(sheet) {
            let Area { first, last } = table.area;
            let mut rows: Vec<u32> = written()
                .filter(|(at, _)| !table.totals && at.row > last.row)
                .filter(|(at, _)| (first.column..=last.column).contains(&at.column))
                .map(|(at, _)| at.row)
                .collect();
            let mut columns: Vec<u32> = written()
                .filter(|(at, _)| at.column > last.column)
                .filter(|(at, _)| (first.row..=last.row).contains(&at.row))
                .map(|(at, _)| at.column)
                .collect();
            // すぐ隣から、すき間なく続く数。
            let run = |lines: &mut Vec<u32>, edge: u32| {
                lines.sort_unstable();
                lines.dedup();
                lines.iter().zip(edge + 1..).take_while(|(line, next)| *line == next).count() as u32
            };
            let (down, right) = (run(&mut rows, last.row), run(&mut columns, last.column));
            let below = Area {
                first: Pos::new(last.row + 1, first.column),
                last: Pos::new(last.row + down, last.column),
            };
            let beside = Area {
                first: Pos::new(first.row, last.column + 1),
                last: Pos::new(last.row, last.column + right),
            };
            let mut new = table.clone();
            for (count, added) in [(down, below), (right, beside)] {
                if count > 0
                    && self.is_blank(sheet, added)
                    && self.check_table_area(sheet, added, None).is_ok()
                {
                    new.area.last = Pos::new(
                        new.area.last.row.max(added.last.row),
                        new.area.last.column.max(added.last.column),
                    );
                    // 両方へ広げると、角の中身を確かめていないので、片方だけにする。
                    return Some((table.clone(), new));
                }
            }
        }
        None
    }

    /// テーブルの範囲を変え、列の全体を指していた参照・書式・グラフも合わせる変更。
    fn stretch_edits(
        &self,
        sheet: usize,
        old: &Table,
        new: &Table,
        mut cells: Vec<(Pos, Cell)>,
    ) -> Result<Vec<Edit>> {
        let (was, now) = (old.body(), new.body());
        let rows_moved = was.last.row != now.last.row;
        let covers = |rows: [u32; 2], columns: [u32; 2]| {
            rows_moved
                && rows == [was.first.row, was.last.row]
                && was.first.column <= columns[0]
                && columns[1] <= was.last.column
        };
        let stretch = |area: Area| {
            let (rows, columns) =
                ([area.first.row, area.last.row], [area.first.column, area.last.column]);
            covers(rows, columns)
                .then_some(Area { last: Pos::new(now.last.row, area.last.column), ..area })
        };
        let written: HashSet<Pos> = cells.iter().map(|(at, _)| *at).collect();

        // 数式。広がる範囲は、最後の行の番号を必ず含む。
        let last = was.last.row.to_string();
        let mut others: Vec<Edit> = Vec::new();
        for home in 0..self.sheets.len() {
            if !rows_moved {
                break;
            }
            let mut changes = Vec::new();
            for (at, text) in self.formulas_with(home, &last) {
                if !text.contains(':') || (home == sheet && written.contains(&at)) {
                    continue;
                }
                let next = self.stretched(&text, home, sheet, &covers, now.last.row);
                if next != text {
                    let mut cell = self.cell(home, at);
                    cell.content = Content::Formula(next);
                    changes.push((at, cell));
                }
            }
            if home == sheet {
                cells.extend(changes);
            } else {
                let changes = self.validated_changes(home, changes)?;
                if !changes.is_empty() {
                    others.push(Edit::Cells { sheet: home, changes });
                }
            }
        }

        // 新しい行に、上の行と同じ数式と表示形式を続ける。
        if now.last.row > was.last.row {
            let places: HashMap<Pos, usize> =
                cells.iter().enumerate().map(|(index, (at, _))| (*at, index)).collect();
            let first = was.first.column.max(now.first.column);
            for column in first..=was.last.column.min(now.last.column) {
                let from = Pos::new(was.last.row, column);
                let above = self.cell(sheet, from);
                let formula = self.formula(sheet, from).filter(|text| {
                    let previous = Pos::new(was.last.row.saturating_sub(1), column);
                    matches!(above.content, Content::Formula(_))
                        && (was.first.row == was.last.row
                            || self
                                .formula(sheet, previous)
                                .is_some_and(|before| translate(&before, previous, from) == *text))
                });
                let formula =
                    formula.map(|text| self.stretched(&text, sheet, sheet, &covers, now.last.row));
                for row in was.last.row + 1..=now.last.row {
                    let at = Pos::new(row, column);
                    if let Some(index) = places.get(&at) {
                        let found = &mut cells[*index].1;
                        found.format = found.format.take().or_else(|| above.format.clone());
                    } else if let Some(text) = &formula
                        && self.cell(sheet, at).content == Content::Empty
                    {
                        let content = Content::Formula(translate(text, from, at));
                        cells.push((at, Cell { content, format: above.format.clone() }));
                    }
                }
            }
        }
        // 新しい列の見出し。
        if new.header && now.last.column > was.last.column {
            let row = new.area.first.row;
            let mut taken = self.table_columns(sheet, old);
            let own = |at: Pos, cells: &[(Pos, Cell)]| {
                cells.iter().find(|(place, _)| *place == at).map(|(_, cell)| cell.content.clone())
            };
            for column in was.last.column + 1..=now.last.column {
                let at = Pos::new(row, column);
                let shown = match own(at, &cells) {
                    Some(Content::Text(text)) => text,
                    Some(Content::Number(number)) => crate::format::plain(number),
                    Some(_) => String::new(),
                    None => self.header_text(sheet, at),
                };
                let used = |name: &str| taken.iter().any(|known| same_name(known, name));
                let name = if shown.is_empty() || used(&shown) {
                    let stem = if shown.is_empty() { "列" } else { &shown };
                    let mut names = (1..).map(|number| format!("{stem}{number}"));
                    names.find(|name| !used(name)).unwrap_or_default()
                } else {
                    shown
                };
                cells.retain(|(place, _)| *place != at);
                cells.push((at, Content::Text(name.clone()).into()));
                taken.push(name);
            }
        }

        // 付属情報。
        let before = self.extras.snapshot();
        let mut sheets = (*before.sheets).clone();
        let mut charts = (*before.charts).clone();
        if let Some(extras) = sheets.get_mut(sheet) {
            stretch_extras(extras, old, new, &stretch);
        }
        for entry in &mut charts {
            for series in &mut entry.chart.series {
                let parts = [&mut series.categories, &mut series.values, &mut series.x_values];
                for (place, area) in parts.into_iter().flatten() {
                    if *place == sheet
                        && let Some(next) = stretch(*area)
                    {
                        *area = next;
                    }
                }
            }
        }
        let after = BookSnapshot {
            sheets: Arc::new(sheets),
            charts: if charts == *before.charts { before.charts.clone() } else { Arc::new(charts) },
        };
        let mut edits = vec![Edit::Extras(ExtrasEdit::Book { before, after })];
        edits.extend(
            self.moved_names(|place, area| (place == sheet).then(|| stretch(area)).flatten()),
        );
        let changes: Vec<Change> = self.validated_changes(sheet, cells)?;
        if !changes.is_empty() {
            edits.push(Edit::Cells { sheet, changes });
        }
        edits.extend(others);
        Ok(edits)
    }

    /// 数式の中の、列の全体を指す参照の下端を変える。
    fn stretched(
        &self,
        text: &str,
        home: usize,
        sheet: usize,
        covers: &impl Fn([u32; 2], [u32; 2]) -> bool,
        bottom: u32,
    ) -> String {
        rewrite(text, |found| {
            let crate::refs::Shape::Area { rows, columns } = found.shape? else { return None };
            let place = match &found.sheet {
                Some(name) => self.sheet_index(name)?,
                None => home,
            };
            let ends = |lines: [Line; 2]| lines.map(|line| line.at);
            if found.external
                || found.last_sheet.is_some()
                || place != sheet
                || !covers(ends(rows), ends(columns))
            {
                return None;
            }
            let rows = [rows[0], Line { at: bottom, ..rows[1] }];
            Some(format!("{}{}", found.prefix, crate::refs::Shape::Area { rows, columns }))
        })
    }
}

fn stretch_extras(
    extras: &mut SheetExtras,
    old: &Table,
    new: &Table,
    stretch: &impl Fn(Area) -> Option<Area>,
) {
    for table in Arc::make_mut(&mut extras.tables) {
        if table.id == old.id {
            *table = new.clone();
        }
    }
    if let Some(filter) = &mut extras.filter
        && filter.area() == old.filter_area()
        && let Some(moved) = filter.resized(new.filter_area())
    {
        *filter = Arc::new(moved);
    }
    if extras.conditions.iter().any(|rule| rule.areas.iter().any(|a| stretch(*a).is_some())) {
        for rule in Arc::make_mut(&mut extras.conditions) {
            rule.areas.iter_mut().for_each(|area| *area = stretch(*area).unwrap_or(*area));
        }
    }
    let entries = extras.validations.entries();
    if entries.iter().any(|entry| entry.areas.iter().any(|a| stretch(*a).is_some())) {
        let mut next = crate::validation::Rules::new();
        for entry in entries {
            let mut entry = entry.clone();
            entry.areas.iter_mut().for_each(|area| *area = stretch(*area).unwrap_or(*area));
            next.load(entry);
        }
        extras.validations = Arc::new(next);
    }
    // 新しい行に、上の行の書式を続ける。
    let (was, now) = (old.body(), new.body());
    for row in was.last.row + 1..=now.last.row {
        for column in was.first.column..=was.last.column {
            extras.style.copy_to_plain(Pos::new(was.last.row, column), Pos::new(row, column));
        }
    }
}

/// 切り取って動かした範囲に丸ごと入るテーブルを、一緒に動かす。
pub(crate) fn move_tables(
    sheets: &mut [SheetExtras],
    (from, source): (usize, Area),
    (to, target): (usize, Area),
    shift: impl Fn(Area) -> Area,
) {
    let moving: Vec<Table> =
        sheets[from].tables.iter().filter(|t| holds(source, t.area)).cloned().collect();
    if moving.is_empty() {
        return;
    }
    let stays = |t: &Table| !(moving.iter().any(|m| m.id == t.id));
    if sheets[to].tables.iter().any(|t| stays(t) && overlaps(t.area, target)) {
        return;
    }
    Arc::make_mut(&mut sheets[from].tables).retain(stays);
    let tables = Arc::make_mut(&mut sheets[to].tables);
    tables.extend(moving.iter().map(|table| Table {
        area: shift(table.area),
        // 列とファイルの中の列の対応が崩れるので、新しいテーブルとして書く。
        origin: None,
        ..table.clone()
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::Condition;

    fn at(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    fn area(text: &str) -> Area {
        Area::parse(text).unwrap()
    }

    /// A1:C4 に、品名・数・計の表。C 列は数式。
    fn book() -> (Book, u32) {
        let mut book = Book::new();
        for (place, text) in [
            ("A1", "品名"),
            ("B1", "数"),
            ("C1", "計"),
            ("A2", "りんご"),
            ("B2", "1"),
            ("C2", "=B2*10"),
            ("A3", "みかん"),
            ("B3", "2"),
            ("C3", "=B3*10"),
            ("E1", "=SUM(B2:B3)"),
        ] {
            book.type_text(0, at(place), text).unwrap();
        }
        let id = book.add_table(0, area("A1:C3"), true).unwrap();
        (book, id)
    }

    fn shown(book: &Book) -> String {
        book.tables(0)[0].area.to_string()
    }

    #[test]
    fn typing_below_grows_the_table() {
        let (mut book, _) = book();
        book.add_name("数量", None, "=B2:B3", 0).unwrap();
        book.type_text(0, at("E2"), "=SUM(数量)").unwrap();
        book.type_text(0, at("B4"), "5").unwrap();
        assert_eq!(shown(&book), "A1:C4");
        assert_eq!(book.formula(0, at("E1")).unwrap(), "=SUM(B2:B4)");
        assert_eq!(book.value(0, at("E1")), Value::Number(8.));
        assert_eq!(book.value(0, at("E2")), Value::Number(8.));
        assert_eq!(book.formula(0, at("C4")).unwrap(), "=B4*10");
        book.undo().unwrap();
        assert_eq!(shown(&book), "A1:C3");
        assert_eq!(book.value(0, at("E1")), Value::Number(3.));
        assert_eq!(book.value(0, at("E2")), Value::Number(3.));
        assert_eq!(book.formula(0, at("C4")), None);
        book.redo().unwrap();
        assert_eq!(book.value(0, at("E2")), Value::Number(8.));
        // 離れた所では広がらない。
        book.type_text(0, at("A6"), "x").unwrap();
        assert_eq!(shown(&book), "A1:C4");
    }

    #[test]
    fn typing_beside_adds_a_named_column() {
        let (mut book, _) = book();
        book.type_text(0, at("D3"), "7").unwrap();
        assert_eq!(shown(&book), "A1:D3");
        assert_eq!(book.value(0, at("D1")), Value::Text("列1".into()));
        book.undo().unwrap();
        assert_eq!((shown(&book).as_str(), book.value(0, at("D1"))), ("A1:C3", Value::Empty));
    }

    #[test]
    fn typed_table_references_become_addresses() {
        let (mut book, _) = book();
        book.type_text(0, at("G1"), "=SUM(テーブル1[数])").unwrap();
        assert_eq!(book.value(0, at("G1")), Value::Number(3.));
        book.type_text(0, at("C2"), "=[@数]*100").unwrap();
        assert_eq!(book.value(0, at("C2")), Value::Number(100.));
        assert_eq!(
            with_table_name("=[@a]+t[b]+[1]S!A1+\"[x]\"", "表"),
            "=表[@a]+t[b]+[1]S!A1+\"[x]\""
        );
    }

    #[test]
    fn headers_are_filled_and_bad_places_are_refused() {
        let mut book = Book::new();
        for (place, text) in [("A1", "値"), ("B1", "値"), ("A2", "1")] {
            book.type_text(0, at(place), text).unwrap();
        }
        let id = book.add_table(0, area("A1:C2"), true).unwrap();
        let names = book.table_columns(0, &book.tables(0)[0]);
        assert_eq!(names, ["値", "値1", "列1"]);
        assert_eq!(book.value(0, at("C1")), Value::Text("列1".into()));
        assert!(book.add_table(0, area("C2:D5"), true).is_err());
        assert!(book.merge_cells(0, area("A2:B2")).is_err());
        assert!(book.set_filter(0, Filter::new(area("A1:B2"))).is_err());
        assert!(book.rename_table(0, id, "A1").is_err());
        book.rename_table(0, id, "売上表").unwrap();
        book.undo().unwrap();
        assert_eq!(book.tables(0)[0].name, "テーブル1");
        book.undo().unwrap();
        assert!(book.tables(0).is_empty());
        assert_eq!(book.value(0, at("C1")), Value::Empty);
    }

    #[test]
    fn totals_are_shown_and_removed() {
        let (mut book, id) = book();
        book.set_table_totals(0, id, true).unwrap();
        assert_eq!(shown(&book), "A1:C4");
        assert_eq!(book.value(0, at("C4")), Value::Number(30.));
        assert_eq!(book.table_total(0, &book.tables(0)[0], 3), Some(Total::Sum));
        book.set_table_total(0, id, 2, Some(Total::Max)).unwrap();
        assert_eq!(book.value(0, at("B4")), Value::Number(2.));
        // 集計行があれば、下に打っても広がらない。
        book.type_text(0, at("A5"), "x").unwrap();
        assert_eq!(shown(&book), "A1:C4");
        book.set_table_totals(0, id, false).unwrap();
        assert_eq!((shown(&book).as_str(), book.value(0, at("C4"))), ("A1:C3", Value::Empty));
        assert!(book.set_table_totals(0, id, true).is_ok());
    }

    #[test]
    fn lines_move_and_shrink_the_table() {
        let (mut book, id) = book();
        book.set_table_totals(0, id, true).unwrap();
        book.insert(0, Axis::Rows, 3, 1).unwrap();
        assert_eq!(shown(&book), "A1:C5");
        book.delete(0, Axis::Rows, 5, 1).unwrap();
        assert_eq!((shown(&book).as_str(), book.tables(0)[0].totals), ("A1:C4", false));
        book.delete(0, Axis::Columns, 1, 1).unwrap();
        assert_eq!(shown(&book), "A1:B4");
        book.delete(0, Axis::Rows, 1, 1).unwrap();
        assert!(book.tables(0).is_empty());
        book.undo().unwrap();
        assert_eq!(shown(&book), "A1:B4");
    }

    #[test]
    fn resizing_carries_the_filter_and_references() {
        let (mut book, id) = book();
        let mut filter = Filter::new(area("A1:C3")).unwrap();
        filter.set_condition(1, Condition::NotBlank);
        book.set_filter(0, Some(filter)).unwrap();
        book.resize_table(0, id, area("A1:D5")).unwrap();
        assert_eq!(book.filter(0).unwrap().area(), area("A1:D5"));
        assert_eq!(book.formula(0, at("E1")).unwrap(), "=SUM(B2:B5)");
        assert_eq!(book.formula(0, at("C5")).unwrap(), "=B5*10");
        assert!(book.resize_table(0, id, area("A2:D5")).is_err());
        book.remove_table(0, id).unwrap();
        assert!(book.tables(0).is_empty() && book.filter(0).is_some());
    }

    #[test]
    fn growing_keeps_what_is_already_there() {
        let (mut book, id) = book();
        book.set_cells(0, "x", vec![(at("C4"), Content::Number(7.).into())]).unwrap();
        book.resize_table(0, id, area("A1:C5")).unwrap();
        assert_eq!(book.value(0, at("C4")), Value::Number(7.));
        assert_eq!(book.formula(0, at("C5")).unwrap(), "=B5*10");
        // 列を減らしながら行を増やしても、外れた列には書かない。
        book.resize_table(0, id, area("A1:B6")).unwrap();
        assert_eq!(book.value(0, at("C6")), Value::Empty);
    }

    #[test]
    fn a_row_of_numbers_does_not_become_the_header() {
        let mut book = Book::new();
        for (place, text) in [("A1", "1"), ("A2", "2"), ("A3", "3")] {
            book.type_text(0, at(place), text).unwrap();
        }
        let id = book.add_table(0, area("A2:A3"), false).unwrap();
        assert!(book.set_table_header(0, id, true).is_err());
        assert_eq!(book.value(0, at("A1")), Value::Number(1.));
        // テーブルと同じ名前は付けられない。
        let name = book.tables(0)[0].name.clone();
        assert!(book.add_name(&name, None, "A1", 0).is_err());
    }

    #[test]
    fn cutting_the_whole_table_moves_it() {
        let (mut book, _) = book();
        book.move_cells(0, area("A1:C3"), 0, at("G5")).unwrap();
        assert_eq!(shown(&book), "G5:I7");
        book.undo().unwrap();
        assert_eq!(shown(&book), "A1:C3");
    }

    #[test]
    fn looks_follow_the_style() {
        let (book, _) = book();
        let table = &book.tables(0)[0];
        let head = look(table, at("A1"));
        assert_eq!((head.fill, head.text, head.bold), (Some(ACCENTS[1]), Some(Color::WHITE), true));
        assert!(look(table, at("A2")).fill.is_some() && look(table, at("A3")).fill.is_none());
        assert_eq!(look(table, at("D2")), Look::default());
        let own = CellStyle { fill: Some(Color::BLACK), ..CellStyle::default() };
        assert_eq!(styled(&own, &head).fill, Some(Color::BLACK));
    }
}
