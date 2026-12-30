//! ブック。セルの中身・数式・履歴をまとめて持ち、変更はすべてここを通す。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use formualizer::eval::engine::EditorError;
use formualizer::workbook::traits::CellData;
use formualizer::{ASTNode, ExcelError, ReferenceType, Workbook, WorkbookConfig};

use crate::address::{Axis, MAX_COLUMNS, MAX_ROWS, Pos};
use crate::extras::{BookExtras, Unfit};
use crate::history::{Edit, Formula, History, SavedSheet, Step};
use crate::input::{ColumnKind, Input, interpret};
use crate::layout::{Layout, Structure};
use crate::load::Name;
use crate::refs::{is_word, word_end};
use crate::track::{ApplyNote, RevertNote, Tracker};
use crate::value::{Content, Kept, Value};

/// セルの中身と、表示形式。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    pub content: Content,
    pub format: Option<Arc<str>>,
}

impl From<Content> for Cell {
    fn from(content: Content) -> Self {
        Self { content, format: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    /// 数式の書き方の誤り。`position` は、数式の中の文字の番号（0から）。
    Formula {
        message: String,
        position: Option<usize>,
    },
    /// 表の大きさの上限を超える。
    OutOfRange,
    NoSuchSheet,
    /// シートの名前が使えない。理由を持つ。
    SheetName(&'static str),
    LastSheet,
    /// 名前が使えない。理由を持つ。
    Name(&'static str),
    /// コメントを変えられない。理由を持つ。
    Note(&'static str),
    /// テーブルを変えられない。理由を持つ。
    Table(&'static str),
    /// ピボットテーブルを作れない。理由を持つ。
    Pivot(String),
    /// エンジンの内部の失敗。
    Engine(String),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::Formula { message, .. } => f.write_str(message),
            EditError::OutOfRange => f.write_str("表の端を超えるため、変更できません"),
            EditError::NoSuchSheet => f.write_str("シートがありません"),
            EditError::SheetName(reason)
            | EditError::Name(reason)
            | EditError::Note(reason)
            | EditError::Table(reason) => f.write_str(reason),
            EditError::Pivot(reason) => f.write_str(reason),
            EditError::LastSheet => f.write_str("最後のシートは削除できません"),
            EditError::Engine(message) => write!(f, "変更できませんでした（{message}）"),
        }
    }
}

impl std::error::Error for EditError {}

impl From<ExcelError> for EditError {
    fn from(error: ExcelError) -> Self {
        EditError::Engine(error.to_string())
    }
}

impl From<EditorError> for EditError {
    fn from(error: EditorError) -> Self {
        EditError::Engine(error.to_string())
    }
}

impl From<formualizer::workbook::IoError> for EditError {
    fn from(error: formualizer::workbook::IoError) -> Self {
        EditError::Engine(error.to_string())
    }
}

pub(crate) type Result<T> = std::result::Result<T, EditError>;

pub(crate) struct Sheet {
    pub name: String,
    /// 数式のあるセル。
    pub formulas: BTreeSet<Pos>,
    /// 空白か改行を含む数式の、打ったままの文字。エンジンは空白を捨てるので、別に持つ。
    pub spaced: BTreeMap<Pos, Arc<str>>,
    /// 計算できないため、読み込んだときの結果のまま残している数式。
    pub kept: BTreeMap<Pos, Arc<Kept>>,
    pub formats: BTreeMap<Pos, Arc<str>>,
    pub kinds: BTreeMap<u32, ColumnKind>,
}

impl Sheet {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            formulas: BTreeSet::new(),
            spaced: BTreeMap::new(),
            kept: BTreeMap::new(),
            formats: BTreeMap::new(),
            kinds: BTreeMap::new(),
        }
    }
}

pub struct Book {
    pub(crate) engine: Workbook,
    pub(crate) sheets: Vec<Sheet>,
    pub(crate) history: History,
    pub(crate) extras: BookExtras,
    /// 読み込んだときのシートの名前。
    pub(crate) first_names: Vec<String>,
    /// 読み込んだ後に構造を変えた操作。元に戻せば、ここからも消える。
    journal: Vec<Structure>,
    pub(crate) tracker: Tracker,
    pub(crate) names: Arc<Vec<Name>>,
    /// 次に作るテーブルの番号。
    pub(crate) next_table: u32,
    pub(crate) needs_fit: bool,
    /// 読み込んでから、まだ一度も行の高さを合わせていない。
    pub(crate) unmeasured: bool,
    pub(crate) unfit: Unfit,
    /// まだ高さを合わせていない操作の数。
    pub(crate) unfit_steps: usize,
}

/// 使っているセル。
#[derive(Clone, Debug, PartialEq)]
pub struct Used {
    pub column: u32,
    pub cell: Cell,
    /// 数式の結果。数式の結果が広がっただけのセルにもある。
    pub result: Option<Value>,
}

impl Default for Book {
    fn default() -> Self {
        Self::new()
    }
}

impl Book {
    /// 空のシートを1枚持つブック。
    pub fn new() -> Self {
        let mut book =
            Self::with_sheets(["Sheet1".to_owned()]).expect("空のブックには、必ずシートを足せる");
        book.clear_unfit();
        book
    }

    pub(crate) fn with_sheets(names: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut engine = Workbook::new_with_config(WorkbookConfig::ephemeral());
        crate::functions::register(&mut engine)?;
        let first_names: Vec<String> = names.into_iter().collect();
        // エンジンは、初めから「Sheet1」を持つことがある。
        for name in &first_names {
            if !engine.has_sheet(name) {
                engine.add_sheet(name)?;
            }
        }
        for name in engine.sheet_names() {
            if !first_names.contains(&name) {
                engine.delete_sheet(&name)?;
            }
        }
        Ok(Self {
            engine,
            sheets: first_names.iter().map(|name| Sheet::new(name)).collect(),
            history: History::default(),
            extras: BookExtras::new(first_names.len()),
            tracker: Tracker::new(first_names.len()),
            first_names,
            journal: Vec::new(),
            names: Arc::default(),
            next_table: 1,
            needs_fit: true,
            unmeasured: true,
            unfit: Unfit::new(),
            unfit_steps: 0,
        })
    }

    // ---- 読む ----

    pub fn sheet_names(&self) -> impl Iterator<Item = &str> {
        self.sheets.iter().map(|sheet| sheet.name.as_str())
    }

    /// 読み込んだとき（新しいブックなら、作ったとき）のシートの名前。
    pub fn first_names(&self) -> &[String] {
        &self.first_names
    }

    pub fn sheet_index(&self, name: &str) -> Option<usize> {
        self.sheets.iter().position(|sheet| same_name(&sheet.name, name))
    }

    /// 計算した後の値。
    pub fn value(&self, sheet: usize, at: Pos) -> Value {
        self.sheets
            .get(sheet)
            .and_then(|sheet| self.engine.get_value(&sheet.name, at.row, at.column))
            .map_or(Value::Empty, Value::from)
    }

    /// セルに入っているもの。数式の結果が広がっただけのセルは空と見なす。
    pub fn cell(&self, sheet: usize, at: Pos) -> Cell {
        let Some(data) = self.sheets.get(sheet) else { return Cell::default() };
        let content = if let Some(kept) = data.kept.get(&at) {
            Content::Kept(kept.clone())
        } else if data.formulas.contains(&at) {
            self.formula_text(sheet, at).map_or(Content::Empty, Content::Formula)
        } else if self.engine.engine().cell_has_spill_projection(&data.name, at.row, at.column) {
            Content::Empty
        } else {
            self.value(sheet, at).into()
        };
        Cell { content, format: data.formats.get(&at).cloned() }
    }

    /// 数式のあるセルと、その数式。
    pub fn formulas(&self, sheet: usize) -> impl Iterator<Item = (Pos, String)> {
        self.sheets
            .get(sheet)
            .into_iter()
            .flat_map(|data| data.formulas.iter())
            .filter_map(move |at| Some((*at, self.formula_text(sheet, *at)?)))
    }

    /// `part` を含む数式だけ。整える前に絞るので、数式が多くても速い。
    pub(crate) fn formulas_with(
        &self,
        sheet: usize,
        part: &str,
    ) -> impl Iterator<Item = (Pos, String)> {
        let data = self.sheets.get(sheet);
        data.into_iter().flat_map(|data| data.formulas.iter().map(move |at| (data, at))).filter_map(
            move |(data, at)| {
                let text = self.engine.get_formula(&data.name, at.row, at.column)?;
                text.contains(part)
                    .then(|| self.formula_text(sheet, *at).map(|text| (*at, text)))?
            },
        )
    }

    /// セルに見せる数式。計算できずに残しているものも含む。
    pub fn formula(&self, sheet: usize, at: Pos) -> Option<String> {
        match self.sheets.get(sheet)?.kept.get(&at) {
            Some(kept) => Some(self.kept_text(kept)),
            None => self.formula_text(sheet, at),
        }
    }

    /// 計算できないため、読み込んだときの結果のまま残している数式。
    pub fn kept(&self, sheet: usize) -> impl Iterator<Item = (Pos, &Kept)> {
        self.sheets
            .get(sheet)
            .into_iter()
            .flat_map(|data| data.kept.iter().map(|(at, kept)| (*at, kept.as_ref())))
    }

    /// 読み込んだ後に、行・列・シートがどう動いたか。
    pub fn layout(&self) -> Layout {
        self.layout_since(0)
    }

    pub(crate) fn layout_since(&self, since: usize) -> Layout {
        let since = since.min(self.journal.len());
        let mut layout = Layout::new(self.first_names.iter().cloned());
        self.journal[..since].iter().for_each(|change| layout.apply(change));
        if since > 0 {
            layout = layout.rebased();
        }
        self.journal[since..].iter().for_each(|change| layout.apply(change));
        layout
    }

    fn kept_text(&self, kept: &Kept) -> String {
        if self.journal.len() <= kept.since {
            return kept.text.clone();
        }
        self.layout_since(kept.since).formula(&kept.text, Some(kept.home))
    }

    /// 使っているセルを、上の行から順に渡す。`visit` が `false` を返したら、やめる。
    pub fn visit_rows(&self, sheet: usize, mut visit: impl FnMut(u32, &[Used]) -> bool) {
        self.scan(sheet, 1..MAX_ROWS + 1, 1..MAX_COLUMNS + 1, &mut visit);
    }

    /// `rows` の行だけを、上から順に渡す。`visit` が `false` を返したら、やめる。
    pub fn visit_rows_in(
        &self,
        sheet: usize,
        rows: Range<u32>,
        mut visit: impl FnMut(u32, &[Used]) -> bool,
    ) {
        self.scan(sheet, rows, 1..MAX_COLUMNS + 1, &mut visit);
    }

    /// 1行分の使っているセルを渡す。
    pub(crate) fn visit_row(&self, sheet: usize, row: u32, mut visit: impl FnMut(&[Used])) {
        if !(1..=MAX_ROWS).contains(&row) {
            return;
        }
        self.scan(sheet, row..row + 1, 1..MAX_COLUMNS + 1, &mut |_, used| {
            visit(used);
            false
        });
    }

    /// 広い表に少しだけ値があるときも速いように、中身のある区画だけを調べる。
    fn scan(
        &self,
        sheet: usize,
        rows: Range<u32>,
        columns: Range<u32>,
        visit: &mut dyn FnMut(u32, &[Used]) -> bool,
    ) {
        let Some(data) = self.sheets.get(sheet) else { return };
        let Some(store) = self.engine.engine().sheet_store().sheet(&data.name) else { return };
        // 数式（計算できないものも）と表示形式のあるセルは、区画に値がなくても調べる。
        let mut marked: Vec<Pos> = data
            .formats
            .range(Pos::new(rows.start, 0)..Pos::new(rows.end, 0))
            .map(|(at, _)| *at)
            .chain(data.formulas.range(Pos::new(rows.start, 0)..Pos::new(rows.end, 0)).copied())
            .chain(
                data.kept.range(Pos::new(rows.start, 0)..Pos::new(rows.end, 0)).map(|(at, _)| *at),
            )
            .filter(|at| columns.contains(&at.column))
            .collect();
        marked.sort_unstable();
        marked.dedup();
        let mut marked = marked.into_iter().peekable();
        let may_spill = !data.formulas.is_empty();
        let read = |at: Pos, marked: bool| -> Option<Used> {
            if !marked {
                let value = store.get_cell_value(at.row as usize - 1, at.column as usize - 1);
                let value = Value::from(value);
                if value == Value::Empty {
                    return None;
                }
                // 印のないセルは、数式でも表示形式つきでもない。残りは、広がった結果だけ。
                let spilled = may_spill
                    && self
                        .engine
                        .engine()
                        .cell_has_spill_projection(&data.name, at.row, at.column);
                if !spilled {
                    return Some(Used {
                        column: at.column,
                        cell: Content::from(value).into(),
                        result: None,
                    });
                }
            }
            let cell = self.cell(sheet, at);
            let result = match &cell.content {
                Content::Formula(_) | Content::Kept(_) => Some(self.value(sheet, at)),
                Content::Empty => Some(self.value(sheet, at)).filter(|v| *v != Value::Empty),
                _ => None,
            };
            (cell != Cell::default() || result.is_some()).then_some(Used {
                column: at.column,
                cell,
                result,
            })
        };
        let mut found = Vec::new();
        // `row` より上に残っている印のあるセルを渡す。
        let mut flush = |marked: &mut std::iter::Peekable<std::vec::IntoIter<Pos>>,
                         row: u32,
                         visit: &mut dyn FnMut(u32, &[Used]) -> bool| {
            while let Some(first) = marked.next_if(|at| at.row < row) {
                found.clear();
                found.extend(read(first, true));
                while let Some(next) = marked.next_if(|at| at.row == first.row) {
                    found.extend(read(next, true));
                }
                if !found.is_empty() && !visit(first.row, &found) {
                    return false;
                }
            }
            true
        };
        let mut used = Vec::new();
        for (index, start) in store.chunk_starts.iter().enumerate() {
            let end = store.chunk_starts.get(index + 1).map_or(store.nrows, |end| *end as u32);
            let band = (*start as u32 + 1).max(rows.start)..(end + 1).min(rows.end);
            if band.is_empty() {
                continue;
            }
            let active: Vec<u32> = (columns.start..columns.end.min(store.columns.len() as u32 + 1))
                .filter(|column| {
                    store.columns[*column as usize - 1].chunk(index).is_some_and(|chunk| {
                        chunk.numbers.is_some()
                            || chunk.text.is_some()
                            || chunk.booleans.is_some()
                            || chunk.errors.is_some()
                            || !chunk.overlay.is_empty()
                            || !chunk.computed_overlay.is_empty()
                    })
                })
                .collect();
            if active.is_empty() {
                continue;
            }
            for row in band {
                if !flush(&mut marked, row, visit) {
                    return;
                }
                used.clear();
                for column in &active {
                    let at = Pos::new(row, *column);
                    while let Some(before) = marked.next_if(|m| *m < at) {
                        used.extend(read(before, true));
                    }
                    let is_marked = marked.next_if_eq(&at).is_some();
                    used.extend(read(at, is_marked));
                }
                while let Some(after) = marked.next_if(|m| m.row == row) {
                    used.extend(read(after, true));
                }
                if !used.is_empty() && !visit(row, &used) {
                    return;
                }
            }
        }
        flush(&mut marked, rows.end, visit);
    }

    /// 使っている範囲の大きさ（行数、列数）。
    pub fn size(&self, sheet: usize) -> (u32, u32) {
        self.sheets
            .get(sheet)
            .and_then(|sheet| self.engine.sheet_dimensions(&sheet.name))
            .unwrap_or_default()
    }

    pub fn column_kind(&self, sheet: usize, column: u32) -> ColumnKind {
        self.sheets
            .get(sheet)
            .and_then(|sheet| sheet.kinds.get(&column))
            .copied()
            .unwrap_or_default()
    }

    /// 作った後、または読み込んだ後に、一度も変えていない。
    pub fn is_untouched(&self) -> bool {
        self.history.is_empty()
    }

    /// 控えから戻すときに、列の型を入れ直す。履歴には残さない。
    pub fn restore_column_kind(&mut self, sheet: usize, column: u32, kind: ColumnKind) {
        self.put_kind(sheet, column, kind);
    }

    /// 型を選んである列。
    pub fn column_kinds(&self, sheet: usize) -> impl Iterator<Item = (u32, ColumnKind)> {
        self.sheets
            .get(sheet)
            .into_iter()
            .flat_map(|data| data.kinds.iter().map(|(column, kind)| (*column, *kind)))
    }

    pub fn undo_label(&self) -> Option<&'static str> {
        self.history.undo_label()
    }

    pub fn redo_label(&self) -> Option<&'static str> {
        self.history.redo_label()
    }

    fn formula_text(&self, sheet: usize, at: Pos) -> Option<String> {
        let data = self.sheets.get(sheet)?;
        let text = self.engine.get_formula(&data.name, at.row, at.column)?;
        let text = tidy(&lost_sheets(&text));
        Some(match data.spaced.get(&at) {
            Some(written) => respaced(written, &text).unwrap_or(text),
            None => text,
        })
    }

    // ---- 変える ----

    /// 打ち込まれた文字を、列の型に従って解釈して入れる。
    pub fn type_text(&mut self, sheet: usize, at: Pos, text: &str) -> Result<()> {
        let cell = self.read_input(sheet, at, text);
        self.enter_cells(sheet, "入力", vec![(at, cell)])
    }

    /// 打ち込まれた文字を、入れずに解釈だけする。
    pub fn read_input(&self, sheet: usize, at: Pos, text: &str) -> Cell {
        let kept = || self.sheets.get(sheet).and_then(|s| s.formats.get(&at)).cloned();
        let mut input = interpret(text, self.column_kind(sheet, at.column));
        // 日付の表示形式が付いたセルでは、打った日付を文字にしない。
        if matches!(input, Input::Text(_))
            && self.column_kind(sheet, at.column) == ColumnKind::Auto
            && let Some(format) = kept().filter(|format| crate::format::is_date(format))
            && let Input::Number { value, .. } = interpret(text, ColumnKind::Date)
        {
            input = Input::Number { value, format: Some(format.to_string()) };
        }
        match input {
            Input::Empty => Cell { content: Content::Empty, format: kept() },
            Input::Text(text) => Cell { content: Content::Text(text), format: kept() },
            Input::Bool(on) => Cell { content: Content::Bool(on), format: kept() },
            Input::Formula(text) => {
                let text = self.read_table_refs(sheet, at, &text);
                Cell { content: Content::Formula(text), format: kept() }
            }
            Input::Number { value, format } => Cell {
                content: Content::Number(value),
                format: format.map(Arc::from).or_else(kept),
            },
        }
    }

    /// 複数のセルを、1回の操作として変える。1つでも誤りがあれば、何も変えない。
    pub fn set_cells(
        &mut self,
        sheet: usize,
        label: &'static str,
        cells: Vec<(Pos, Cell)>,
    ) -> Result<()> {
        let changes = self.validated_changes(sheet, cells)?;
        if changes.is_empty() {
            return Ok(());
        }
        if let Some(extra) = self.auto_wrap_edit(sheet, &changes) {
            self.perform_many(label, vec![Edit::Cells { sheet, changes }, Edit::Extras(extra)])
        } else {
            self.perform(label, Edit::Cells { sheet, changes })
        }
    }

    pub fn insert(&mut self, sheet: usize, axis: Axis, at: u32, count: u32) -> Result<()> {
        self.check_lines(sheet, axis, at, count)?;
        self.check_pivot_lines(sheet, axis, at, None)?;
        let label = match axis {
            Axis::Rows => "行の挿入",
            Axis::Columns => "列の挿入",
        };
        let before = self.all_formulas();
        // 端から押し出される列の型。
        let kinds = match axis {
            Axis::Rows => Vec::new(),
            Axis::Columns => {
                let first = (MAX_COLUMNS + 1).saturating_sub(count).max(at);
                self.data(sheet)?.kinds.range(first..).map(|(c, k)| (*c, *k)).collect()
            }
        };
        let edit = Edit::Insert { sheet, axis, at, count, kinds, formulas: Vec::new() };
        self.perform(label, edit)?;
        // 端から押し出された参照だけは、行を消しても元に戻らない。
        let lost = before
            .into_iter()
            .filter(|old| {
                let at =
                    if old.sheet == sheet { axis.after_insert(old.at, at, count) } else { old.at };
                self.formula_text(old.sheet, at)
                    .is_none_or(|now| now.contains("#REF!") && !old.text.contains("#REF!"))
            })
            .collect();
        self.amend_formulas(lost);
        Ok(())
    }

    pub fn delete(&mut self, sheet: usize, axis: Axis, at: u32, count: u32) -> Result<()> {
        self.check_lines(sheet, axis, at, count)?;
        self.check_pivot_lines(sheet, axis, at, Some(count))?;
        let label = match axis {
            Axis::Rows => "行の削除",
            Axis::Columns => "列の削除",
        };
        let cells = self.cells_in_lines(sheet, axis, at, count);
        let kinds = match axis {
            Axis::Rows => Vec::new(),
            Axis::Columns => {
                self.data(sheet)?.kinds.range(at..at + count).map(|(c, k)| (*c, *k)).collect()
            }
        };
        let before = self.all_formulas();
        let edit = Edit::Delete { sheet, axis, at, count, cells, kinds, formulas: Vec::new() };
        self.perform(label, edit)?;
        let changed = before
            .into_iter()
            .filter(|old| {
                let now = if old.sheet == sheet {
                    // 消えた数式は `cells` にある。
                    let Some(now) = axis.after_delete(old.at, at, count) else { return false };
                    now
                } else {
                    old.at
                };
                self.formula_text(old.sheet, now).is_none_or(|text| text != old.text)
            })
            .collect();
        self.amend_formulas(changed);
        Ok(())
    }

    /// 列の型を選ぶ。すでにあるセルの中身は変えない。
    pub fn set_column_kind(&mut self, sheet: usize, column: u32, kind: ColumnKind) -> Result<()> {
        self.set_column_kinds(sheet, column..=column, kind)
    }

    /// 並んだ列の型を、1回の操作として選ぶ。
    pub fn set_column_kinds(
        &mut self,
        sheet: usize,
        columns: std::ops::RangeInclusive<u32>,
        kind: ColumnKind,
    ) -> Result<()> {
        self.data(sheet)?;
        if *columns.start() < 1 || *columns.end() > MAX_COLUMNS {
            return Err(EditError::OutOfRange);
        }
        let before: Vec<_> = columns
            .map(|column| (column, self.column_kind(sheet, column)))
            .filter(|(_, before)| *before != kind)
            .collect();
        if before.is_empty() {
            return Ok(());
        }
        self.perform("列の型の変更", Edit::Kind { sheet, before, after: kind })
    }

    /// 最後にシートを足す。名前が空いていなければ番号を付ける。
    pub fn add_sheet(&mut self) -> Result<usize> {
        let name = (1..)
            .map(|number| format!("Sheet{number}"))
            .find(|name| self.sheet_index(name).is_none())
            .unwrap_or_default();
        let index = self.sheets.len();
        self.perform("シートの追加", Edit::AddSheet { index, name })?;
        Ok(index)
    }

    pub fn rename_sheet(&mut self, index: usize, name: &str) -> Result<()> {
        let before = self.data(index)?.name.clone();
        let name = name.trim();
        if before == name {
            return Ok(());
        }
        check_sheet_name(name)?;
        if self.sheet_index(name).is_some_and(|other| other != index) {
            return Err(EditError::SheetName("同じ名前のシートがあります"));
        }
        let edit = Edit::RenameSheet { index, before, after: name.to_owned() };
        self.perform("シートの名前の変更", edit)
    }

    pub fn move_sheet(&mut self, from: usize, to: usize) -> Result<()> {
        self.data(from)?;
        self.data(to)?;
        if from == to {
            return Ok(());
        }
        self.perform("シートの移動", Edit::MoveSheet { from, to })
    }

    pub fn delete_sheet(&mut self, index: usize) -> Result<()> {
        let data = self.data(index)?;
        if self.sheets.len() == 1 {
            return Err(EditError::LastSheet);
        }
        let saved = Arc::new(SavedSheet {
            name: data.name.clone(),
            kinds: data.kinds.iter().map(|(column, kind)| (*column, *kind)).collect(),
            cells: self.cells_in_lines(index, Axis::Rows, 1, Axis::Rows.limit()),
        });
        let mut before = self.all_formulas();
        before.retain(|old| old.sheet != index);
        self.perform("シートの削除", Edit::DeleteSheet { index, saved, formulas: Vec::new() })?;
        before.retain(|old| {
            let sheet = if old.sheet > index { old.sheet - 1 } else { old.sheet };
            self.formula_text(sheet, old.at).is_none_or(|text| text != old.text)
        });
        self.amend_formulas(before);
        Ok(())
    }

    /// 最後の2つの操作を、1回で元に戻せるようにする。
    pub(crate) fn join_last_steps(&mut self) {
        self.history.join_last();
    }

    /// 直前の操作を取り消し、その名前を返す。
    pub fn undo(&mut self) -> Result<Option<&'static str>> {
        self.flush_pending();
        let Some(step) = self.history.take_undo() else { return Ok(None) };
        let structures = step.edits.iter().filter(|edit| edit.structure().is_some()).count();
        let undone = self.journal.split_off(self.journal.len() - structures);
        let mut notes = Vec::with_capacity(step.edits.len());
        let mut done = Ok(());
        for edit in step.edits.iter().rev() {
            match self.revert_for_undo(edit) {
                Ok(note) => notes.push(note),
                Err(error) => {
                    done = Err(error);
                    break;
                }
            }
        }
        let done = done.and_then(|()| if structures > 0 { self.sync_names() } else { Ok(()) });
        if let Err(error) = done {
            self.journal.extend(undone);
            // 失敗しても、操作の記録は失わない。
            self.history.put_done(step);
            return Err(error);
        }
        let (from_rev, to_rev) = (step.after_revision, step.before_revision);
        for (edit, note) in step.edits.iter().rev().zip(notes) {
            self.tracker.record_revert(edit, "元に戻す", from_rev, to_rev, note);
        }
        let label = step.label;
        self.mark_undone(&step);
        self.history.put_undone(step);
        self.recalculate()?;
        Ok(Some(label))
    }

    pub fn redo(&mut self) -> Result<Option<&'static str>> {
        self.flush_pending();
        let Some(step) = self.history.take_redo() else { return Ok(None) };
        let mut notes = Vec::with_capacity(step.edits.len());
        let mut done = Ok(());
        for edit in &step.edits {
            match self.apply_for_redo(edit) {
                Ok(note) => notes.push(note),
                Err(error) => {
                    done = Err(error);
                    break;
                }
            }
        }
        if let Err(error) = done {
            self.history.put_undone(step);
            return Err(error);
        }
        let (from_rev, to_rev, label) = (step.before_revision, step.after_revision, step.label);
        for (edit, note) in step.edits.iter().zip(notes) {
            self.tracker.record_apply(edit, label, from_rev, to_rev, note);
        }
        self.journal.extend(step.edits.iter().filter_map(Edit::structure));
        self.history.put_done(step);
        self.clear_unfit();
        self.recalculate()?;
        Ok(Some(label))
    }

    // ---- 内部 ----

    pub(crate) fn journal_len(&self) -> usize {
        self.journal.len()
    }

    pub(crate) fn data(&self, sheet: usize) -> Result<&Sheet> {
        self.sheets.get(sheet).ok_or(EditError::NoSuchSheet)
    }

    /// エンジンが受け取れない参照を、書き込む前に断る。
    pub(crate) fn check_references(&self, tree: &ASTNode) -> Result<()> {
        let refuse = |message: String| Err(EditError::Formula { message, position: None });
        for reference in tree.get_dependencies() {
            let names = match reference {
                ReferenceType::External(_) => {
                    return refuse("ほかのブックへの参照には対応していません".to_owned());
                }
                ReferenceType::Cell { sheet, .. } | ReferenceType::Range { sheet, .. } => {
                    [sheet.as_deref(), None]
                }
                ReferenceType::Cell3D { sheet_first, sheet_last, .. }
                | ReferenceType::Range3D { sheet_first, sheet_last, .. } => {
                    [Some(sheet_first.as_str()), Some(sheet_last.as_str())]
                }
                ReferenceType::Table(_) | ReferenceType::NamedRange(_) => [None, None],
            };
            for name in names.into_iter().flatten() {
                if self.sheet_index(name).is_none() {
                    return refuse(format!("「{name}」というシートはありません"));
                }
            }
        }
        Ok(())
    }

    fn check_lines(&self, sheet: usize, axis: Axis, at: u32, count: u32) -> Result<()> {
        self.data(sheet)?;
        let last = at.checked_add(count).ok_or(EditError::OutOfRange)?;
        if at == 0 || count == 0 || last > axis.limit() + 1 {
            return Err(EditError::OutOfRange);
        }
        Ok(())
    }

    fn perform(&mut self, label: &'static str, edit: Edit) -> Result<()> {
        self.flush_pending();
        let extras = self.prepare_extras_for(&edit);
        let sheet_names_before = if edit.structure().is_some() {
            self.sheets.iter().map(|s| s.name.clone()).collect()
        } else {
            Vec::new()
        };
        let deleted_sheet_name = match &edit {
            Edit::DeleteSheet { index, .. } => self.sheets.get(*index).map(|s| s.name.clone()),
            _ => None,
        };
        if let Err(error) = self.apply_raw(&edit) {
            // 途中まで書いたセルを、元の中身に戻す。
            if matches!(edit, Edit::Cells { .. }) {
                self.revert_raw(&edit)?;
                self.recalculate()?;
            }
            return Err(error);
        }
        let from_rev = self.history.revision();
        let to_rev = self.history.next_revision() + 1;
        self.tracker.record_perform(
            &edit,
            label,
            from_rev,
            to_rev,
            &sheet_names_before,
            deleted_sheet_name,
        );
        self.journal.extend(edit.structure());
        let mut edits = vec![edit];
        if let Some(extra) = extras {
            self.apply_extras(&extra);
            edits.push(Edit::Extras(extra));
        }
        self.mark_unfit(&edits);
        self.history.push(Step::new(label, edits));
        self.recalculate()
    }

    /// 直前の操作に、戻すときに要る数式を書き足す。
    fn amend_formulas(&mut self, found: Vec<Formula>) {
        if found.is_empty() {
            return;
        }
        let Some(mut step) = self.history.take_undo() else { return };
        if let Some(
            Edit::Insert { formulas, .. }
            | Edit::Delete { formulas, .. }
            | Edit::DeleteSheet { formulas, .. },
        ) = step.edits.first_mut()
        {
            *formulas = found;
        }
        self.history.put_done(step);
    }

    fn flush_pending(&mut self) {
        if self.tracker.has_pending()
            && self.history.revision() != self.tracker.pending_base_revision()
            && let Some(label) = self.history.undo_label()
        {
            self.tracker.commit_pending(label);
        }
    }

    pub(crate) fn recalculate(&mut self) -> Result<()> {
        self.flush_pending();
        self.engine.evaluate_all()?;
        Ok(())
    }

    fn all_formulas(&self) -> Vec<Formula> {
        (0..self.sheets.len())
            .flat_map(|sheet| {
                self.formulas(sheet).map(move |(at, text)| Formula { sheet, at, text })
            })
            .collect()
    }

    /// 指定した行（または列）にある、空でないセル。
    fn cells_in_lines(&self, sheet: usize, axis: Axis, at: u32, count: u32) -> Vec<(Pos, Cell)> {
        let end = at.saturating_add(count);
        let (rows, columns) = match axis {
            Axis::Rows => (at..end.min(MAX_ROWS + 1), 1..MAX_COLUMNS + 1),
            Axis::Columns => (1..MAX_ROWS + 1, at..end.min(MAX_COLUMNS + 1)),
        };
        let mut found = Vec::new();
        self.scan(sheet, rows, columns, &mut |row, cells| {
            let cells = cells.iter().filter(|used| used.cell != Cell::default());
            found.extend(cells.map(|used| (Pos::new(row, used.column), used.cell.clone())));
            true
        });
        found
    }

    pub(crate) fn write<'a>(
        &mut self,
        sheet: usize,
        cells: impl Iterator<Item = (Pos, &'a Cell)>,
    ) -> Result<()> {
        let cells: Vec<_> = cells.collect();
        self.clear_spills(sheet, &cells)?;
        let data = self.sheets.get_mut(sheet).ok_or(EditError::NoSuchSheet)?;
        let mut batch = BTreeMap::new();
        let mut circular = Vec::new();
        for (at, cell) in &cells {
            let mut formula = None;
            if let Content::Formula(text) = &cell.content {
                // 自分を参照する数式を、エンジンは1つずつの編集では断る。
                // 一括の入口なら受け取り、値を #CIRC! にするので、そちらを使う。
                match refers_to_itself(text, &data.name, *at) {
                    // 前の中身は、先に空にしておく。
                    Some(tree) => circular.push((at.row, at.column, tree)),
                    None => formula = Some(text.clone()),
                }
            }
            let value = formula.is_none().then(|| cell.content.literal());
            batch.insert((at.row, at.column), CellData { value, formula, style: None });
        }
        let Some(start) = batch.keys().next().copied() else { return Ok(()) };
        self.engine.write_range(&data.name, start, batch)?;
        if !circular.is_empty() {
            self.engine.engine_mut().bulk_set_formulas(&data.name, circular)?;
        }
        // エンジンが受け取った後で、こちらの記録を合わせる。
        for (at, cell) in cells {
            match &cell.format {
                Some(format) => data.formats.insert(at, format.clone()),
                None => data.formats.remove(&at),
            };
            match cell.content {
                Content::Formula(_) => data.formulas.insert(at),
                _ => data.formulas.remove(&at),
            };
            match &cell.content {
                Content::Formula(text) if has_space(text) => {
                    data.spaced.insert(at, text.as_str().into())
                }
                _ => data.spaced.remove(&at),
            };
            match &cell.content {
                Content::Kept(kept) => data.kept.insert(at, kept.clone()),
                _ => data.kept.remove(&at),
            };
        }
        Ok(())
    }

    /// 結果が隣へ広がっている数式を別の数式で置き換える前に、広がりを消しておく。
    /// 消さないと、エンジンは前の広がりの値を新しい数式の計算に使ってしまう。
    fn clear_spills(&mut self, sheet: usize, cells: &[(Pos, &Cell)]) -> Result<()> {
        let data = self.data(sheet)?;
        let engine = self.engine.engine();
        let spilled = |row, column| engine.cell_has_spill_projection(&data.name, row, column);
        let anchors: BTreeMap<_, _> = cells
            .iter()
            .filter(|(at, cell)| {
                matches!(cell.content, Content::Formula(_))
                    && data.formulas.contains(at)
                    && (spilled(at.row + 1, at.column) || spilled(at.row, at.column + 1))
            })
            .map(|(at, _)| {
                let empty =
                    CellData { value: Some(Content::Empty.literal()), formula: None, style: None };
                ((at.row, at.column), empty)
            })
            .collect();
        let Some(start) = anchors.keys().next().copied() else { return Ok(()) };
        let name = data.name.clone();
        self.engine.write_range(&name, start, anchors)?;
        self.recalculate()
    }

    /// 今の形と違う数式だけを書き直し、書き換えたセルの元の内容を返す。
    fn restore_formulas(&mut self, formulas: &[Formula]) -> Result<Vec<(usize, Pos, Cell)>> {
        let mut changed = Vec::new();
        for old in formulas {
            if self.formula_text(old.sheet, old.at).as_deref() != Some(old.text.as_str()) {
                self.data(old.sheet)?;
                let before = self.cell(old.sheet, old.at);
                let format = before.format.clone();
                let cell = Cell { content: Content::Formula(old.text.clone()), format };
                self.write(old.sheet, std::iter::once((old.at, &cell)))?;
                changed.push((old.sheet, old.at, before));
            }
        }
        Ok(changed)
    }

    fn insert_lines(&mut self, sheet: usize, axis: Axis, at: u32, count: u32) -> Result<()> {
        let data = self.sheets.get_mut(sheet).ok_or(EditError::NoSuchSheet)?;
        let marked = data.formats.keys().chain(&data.formulas).chain(data.kept.keys());
        let last = marked.map(|pos| axis.of(*pos)).max();
        if last.is_some_and(|last| last >= at && last.saturating_add(count) > axis.limit()) {
            return Err(EditError::OutOfRange);
        }
        let engine = self.engine.engine_mut();
        let done = match axis {
            Axis::Rows => engine.insert_rows(&data.name, at, count),
            Axis::Columns => engine.insert_columns(&data.name, at, count),
        };
        done.map_err(|error| match error {
            // 端のセルが押し出されるとき。
            EditorError::Excel(_) => EditError::OutOfRange,
            other => other.into(),
        })?;
        let moved = |pos: Pos| axis.after_insert(pos, at, count);
        data.formulas = std::mem::take(&mut data.formulas).into_iter().map(moved).collect();
        data.spaced =
            std::mem::take(&mut data.spaced).into_iter().map(|(p, t)| (moved(p), t)).collect();
        data.formats =
            std::mem::take(&mut data.formats).into_iter().map(|(p, f)| (moved(p), f)).collect();
        data.kept =
            std::mem::take(&mut data.kept).into_iter().map(|(p, k)| (moved(p), k)).collect();
        if axis == Axis::Columns {
            data.kinds = std::mem::take(&mut data.kinds)
                .into_iter()
                .map(|(column, kind)| (if column < at { column } else { column + count }, kind))
                .filter(|(column, _)| *column <= MAX_COLUMNS)
                .collect();
        }
        Ok(())
    }

    fn delete_lines(&mut self, sheet: usize, axis: Axis, at: u32, count: u32) -> Result<()> {
        // 消す範囲の数式は、先に空にする。エンジン（0.18.0）は、数式のある行を消すと内部に
        // 跡を残し、後の挿入でその跡が、生きている数式の場所を奪う。奪われた数式は再計算
        // されず、誤った値が残る。空にした数式は跡を残さない。
        let empty = Cell::default();
        let doomed: Vec<Pos> = self
            .data(sheet)?
            .formulas
            .iter()
            .filter(|pos| (at..at + count).contains(&axis.of(**pos)))
            .copied()
            .collect();
        self.write(sheet, doomed.into_iter().map(|pos| (pos, &empty)))?;
        let data = self.sheets.get_mut(sheet).ok_or(EditError::NoSuchSheet)?;
        let engine = self.engine.engine_mut();
        match axis {
            Axis::Rows => engine.delete_rows(&data.name, at, count)?,
            Axis::Columns => engine.delete_columns(&data.name, at, count)?,
        };
        let moved = |pos: Pos| axis.after_delete(pos, at, count);
        data.formulas = std::mem::take(&mut data.formulas).into_iter().filter_map(moved).collect();
        data.spaced = std::mem::take(&mut data.spaced)
            .into_iter()
            .filter_map(|(pos, text)| Some((moved(pos)?, text)))
            .collect();
        data.formats = std::mem::take(&mut data.formats)
            .into_iter()
            .filter_map(|(pos, format)| Some((moved(pos)?, format)))
            .collect();
        data.kept = std::mem::take(&mut data.kept)
            .into_iter()
            .filter_map(|(pos, kept)| Some((moved(pos)?, kept)))
            .collect();
        if axis == Axis::Columns {
            data.kinds = std::mem::take(&mut data.kinds)
                .into_iter()
                .filter_map(|(column, kind)| {
                    Some((axis.after_delete(Pos::new(1, column), at, count)?.column, kind))
                })
                .collect();
        }
        Ok(())
    }

    fn put_kind(&mut self, sheet: usize, column: u32, kind: ColumnKind) {
        if let Some(data) = self.sheets.get_mut(sheet) {
            match kind {
                ColumnKind::Auto => data.kinds.remove(&column),
                _ => data.kinds.insert(column, kind),
            };
        }
    }

    fn add_named(&mut self, index: usize, name: &str) -> Result<()> {
        self.engine.add_sheet(name)?;
        self.sheets.insert(index, Sheet::new(name));
        Ok(())
    }

    fn remove_at(&mut self, index: usize) -> Result<()> {
        let name = self.data(index)?.name.clone();
        self.engine.delete_sheet(&name)?;
        self.sheets.remove(index);
        Ok(())
    }

    fn rename_at(&mut self, index: usize, name: &str) -> Result<()> {
        let before = self.data(index)?.name.clone();
        self.engine.rename_sheet(&before, name)?;
        self.sheets[index].name = name.to_owned();
        Ok(())
    }

    fn move_at(&mut self, from: usize, to: usize) {
        let sheet = self.sheets.remove(from);
        self.sheets.insert(to, sheet);
    }

    pub(crate) fn apply(&mut self, edit: &Edit) -> Result<()> {
        if let Edit::Cells { sheet, changes } = edit {
            self.tracker.begin_pending(self.history.revision());
            if let Err(error) = self.apply_raw(edit) {
                self.tracker.mark_apply_failed();
                return Err(error);
            }
            self.tracker.apply_cells_pending(*sheet, changes);
            return Ok(());
        }
        self.apply_raw(edit)
    }

    pub(crate) fn revert(&mut self, edit: &Edit) -> Result<()> {
        let result = self.revert_raw(edit).map(|_| ());
        if self.tracker.take_apply_failed() {
            return result;
        }
        if matches!(edit, Edit::Cells { .. }) {
            self.tracker.rollback_last_pending();
        }
        result
    }

    fn apply_for_redo(&mut self, edit: &Edit) -> Result<ApplyNote> {
        let mut note = ApplyNote::default();
        if edit.structure().is_some() {
            note.sheet_names_before = self.sheets.iter().map(|s| s.name.clone()).collect();
        }
        match edit {
            Edit::Cells { sheet, changes } => {
                for change in changes {
                    if self.tracker.needs_before(*sheet, change.at) {
                        note.before_cells.push((change.at, self.cell(*sheet, change.at)));
                    }
                }
            }
            Edit::DeleteSheet { index, .. } => {
                note.deleted_sheet_name = self.sheets.get(*index).map(|s| s.name.clone());
            }
            _ => {}
        }
        self.apply_raw(edit)?;
        Ok(note)
    }

    fn revert_for_undo(&mut self, edit: &Edit) -> Result<RevertNote> {
        let mut note = RevertNote::default();
        if edit.inverse_structure().is_some() {
            note.sheet_names_before = self.sheets.iter().map(|s| s.name.clone()).collect();
        }
        match edit {
            Edit::Cells { sheet, changes } => {
                for change in changes {
                    if self.tracker.needs_before(*sheet, change.at) {
                        note.before_cells.push((change.at, self.cell(*sheet, change.at)));
                    }
                }
            }
            Edit::AddSheet { index, .. } => {
                note.deleted_sheet_name = self.sheets.get(*index).map(|s| s.name.clone());
            }
            _ => {}
        }
        note.restored_formulas = self.revert_raw(edit)?;
        Ok(note)
    }

    fn apply_raw(&mut self, edit: &Edit) -> Result<()> {
        match edit {
            Edit::Cells { sheet, changes } => {
                self.write(*sheet, changes.iter().map(|change| (change.at, &change.after)))
            }
            Edit::Insert { sheet, axis, at, count, .. } => {
                self.insert_lines(*sheet, *axis, *at, *count)
            }
            Edit::Delete { sheet, axis, at, count, .. } => {
                self.delete_lines(*sheet, *axis, *at, *count)
            }
            Edit::Kind { sheet, before, after } => {
                for (column, _) in before {
                    self.put_kind(*sheet, *column, *after);
                }
                Ok(())
            }
            Edit::AddSheet { index, name } => self.add_named(*index, name),
            Edit::DeleteSheet { index, .. } => self.remove_at(*index),
            Edit::RenameSheet { index, after, .. } => self.rename_at(*index, after),
            Edit::MoveSheet { from, to } => {
                self.move_at(*from, *to);
                Ok(())
            }
            Edit::Names { after, .. } => self.put_names(after),
            Edit::Extras(extra) => {
                self.apply_extras(extra);
                Ok(())
            }
        }
    }

    fn revert_raw(&mut self, edit: &Edit) -> Result<Vec<(usize, Pos, Cell)>> {
        match edit {
            Edit::Cells { sheet, changes } => {
                self.write(*sheet, changes.iter().map(|change| (change.at, &change.before)))?;
                Ok(Vec::new())
            }
            Edit::Insert { sheet, axis, at, count, kinds, formulas } => {
                self.delete_lines(*sheet, *axis, *at, *count)?;
                for (column, kind) in kinds {
                    self.put_kind(*sheet, *column, *kind);
                }
                self.restore_formulas(formulas)
            }
            Edit::Delete { sheet, axis, at, count, cells, kinds, formulas } => {
                self.insert_lines(*sheet, *axis, *at, *count)?;
                self.write(*sheet, cells.iter().map(|(at, cell)| (*at, cell)))?;
                for (column, kind) in kinds {
                    self.put_kind(*sheet, *column, *kind);
                }
                self.restore_formulas(formulas)
            }
            Edit::Kind { sheet, before, .. } => {
                for (column, kind) in before {
                    self.put_kind(*sheet, *column, *kind);
                }
                Ok(Vec::new())
            }
            Edit::AddSheet { index, .. } => {
                self.remove_at(*index)?;
                Ok(Vec::new())
            }
            Edit::DeleteSheet { index, saved, formulas } => {
                self.add_named(*index, &saved.name)?;
                self.write(*index, saved.cells.iter().map(|(at, cell)| (*at, cell)))?;
                for (column, kind) in &saved.kinds {
                    self.put_kind(*index, *column, *kind);
                }
                self.restore_formulas(formulas)
            }
            Edit::RenameSheet { index, before, .. } => {
                self.rename_at(*index, before)?;
                Ok(Vec::new())
            }
            Edit::MoveSheet { from, to } => {
                self.move_at(*to, *from);
                Ok(Vec::new())
            }
            Edit::Names { before, .. } => {
                self.put_names(before)?;
                Ok(Vec::new())
            }
            Edit::Extras(extra) => {
                self.revert_extras(extra);
                Ok(Vec::new())
            }
        }
    }
}

/// シートの名前は、大文字と小文字を区別しない。
pub(crate) fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Excel で開けなくなる名前を断る。
pub(crate) fn check_sheet_name(name: &str) -> Result<()> {
    let reason = if name.is_empty() {
        "シートの名前を入れてください"
    } else if name.encode_utf16().count() > 31 {
        "シートの名前は31文字までです"
    } else if name.contains(['\\', '/', '?', '*', '[', ']', ':']) {
        "シートの名前に \\ / ? * [ ] : は使えません"
    } else if name.starts_with('\'') || name.ends_with('\'') {
        "シートの名前の先頭と末尾に ' は使えません"
    } else {
        return Ok(());
    };
    Err(EditError::SheetName(reason))
}

pub(crate) fn check_formula(text: &str) -> Result<ASTNode> {
    let error = match formualizer::parse::parser::parse(text) {
        Ok(tree) => return Ok(tree),
        Err(error) => error,
    };
    let count = |c: char| outside_quotes(text).filter(|(_, found)| *found == c).count();
    let (open, close) = (count('('), count(')'));
    let message = if text.matches('"').count() % 2 == 1 {
        "文字を囲む「\"」が閉じていません".to_owned()
    } else if open > close {
        format!("「)」が{}個足りません", open - close)
    } else if close > open {
        format!("「)」が{}個多くあります", close - open)
    } else if text.contains(['（', '）', '，', '＋', '＊']) {
        "数式の記号が全角になっています。半角で入れてください".to_owned()
    } else {
        "数式の書き方が正しくありません".to_owned()
    };
    // 解析器の位置はバイト数なので、文字の番号に直す。
    let position = error
        .position
        .map(|bytes| text.char_indices().take_while(|(index, _)| *index < bytes).count());
    Err(EditError::Formula { message, position })
}

/// エンジンが返すのと同じ書き方にそろえる。読めない数式は `None`。
pub fn canonical(text: &str) -> Option<String> {
    let tree = formualizer::parse::parser::parse(text).ok()?;
    Some(tidy(&formualizer::parse::canonical_formula(&tree)))
}

/// 数式が、それを入れるセル自身を参照していれば、その構文木を返す。
pub(crate) fn refers_to_itself(text: &str, sheet: &str, at: Pos) -> Option<ASTNode> {
    let tree = formualizer::parse::parser::parse(text).ok()?;
    let here = |name: &Option<String>| name.as_ref().is_none_or(|name| same_name(name, sheet));
    let found = tree.get_dependencies().into_iter().any(|reference| match reference {
        ReferenceType::Cell { sheet, row, col, .. } => here(sheet) && Pos::new(*row, *col) == at,
        ReferenceType::Range { sheet, start_row, start_col, end_row, end_col, .. } => {
            let within = |line: u32, start: &Option<u32>, end: &Option<u32>| {
                start.is_none_or(|start| start <= line) && end.is_none_or(|end| line <= end)
            };
            here(sheet)
                && within(at.row, start_row, end_row)
                && within(at.column, start_col, end_col)
        }
        _ => false,
    });
    found.then_some(tree)
}

/// 「"」と「'」で囲まれた部分を除いた文字。
fn outside_quotes(text: &str) -> impl Iterator<Item = (usize, char)> {
    let mut quote = None;
    text.char_indices().filter(move |(_, c)| match quote {
        Some(open) => {
            if *c == open {
                quote = None;
            }
            false
        }
        None if *c == '"' || *c == '\'' => {
            quote = Some(*c);
            false
        }
        None => true,
    })
}

/// 削除されたシートへの参照を、エンジンは内部の名前で残す。Excel と同じ `#REF!` にする。
fn lost_sheets(text: &str) -> String {
    const MARK: &str = "__FZ_MISSING_SHEET__";
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(MARK) {
        let quoted = rest[..start].ends_with('\'');
        result.push_str(&rest[..start - usize::from(quoted)]);
        let after = &rest[start + MARK.len()..];
        let end = if quoted { "'!" } else { "!" };
        let place = after.find(end).map_or("", |at| &after[at + end.len()..]);
        result.push_str("#REF!");
        rest =
            place.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '$' || c == ':');
    }
    result.push_str(rest);
    result
}

const SPACES: [char; 4] = [' ', '\n', '\r', '\t'];

/// 文字列の外に、空白か改行があるか。
pub(crate) fn has_space(text: &str) -> bool {
    text.contains(SPACES) && outside_quotes(text).any(|(_, c)| SPACES.contains(&c))
}

/// 数式の部分。前の空白、文字、語（囲まれた文字を含む）か。
fn pieces(mut text: &str) -> Vec<(&str, &str, bool)> {
    let mut found = Vec::new();
    loop {
        let body = text.trim_start_matches(SPACES);
        let space = &text[..text.len() - body.len()];
        let Some(c) = body.chars().next() else {
            found.push((space, "", false));
            return found;
        };
        let length = if c == '"' || c == '\'' {
            let mut at = 1;
            loop {
                match body[at..].find(c) {
                    // 2つ続く印は、中の文字。
                    Some(next) if body[at + next + 1..].starts_with(c) => at += next + 2,
                    Some(next) => break at + next + 1,
                    None => break body.len(),
                }
            }
        } else if is_word(c) {
            word_end(body)
        } else {
            c.len_utf8()
        };
        found.push((space, &body[..length], c == '"' || c == '\'' || is_word(c)));
        text = &body[length..];
    }
}

/// `written` の空白と改行を、`text` に写す。参照の場所と大文字・小文字の違いは `text` に合わせる。
/// 形が違えば `None`。
fn respaced(written: &str, text: &str) -> Option<String> {
    let mut to = pieces(text).into_iter().peekable();
    let mut out = String::with_capacity(written.len());
    for (space, piece, word) in pieces(written) {
        out.push_str(space);
        match to.next_if(|next| next.2 == word && (word || next.1 == piece)) {
            Some(next) => out.push_str(next.1),
            // なくても意味の変わらないかっこを、エンジンは省く。
            None if piece == "(" || piece == ")" => out.push_str(piece),
            None => return None,
        }
    }
    to.next().is_none().then_some(out)
}

/// エンジンが演算子の前後に入れる空白を除き、Excel と同じ書き方にする。
/// 範囲の重なりを表す空白は、演算子に隣り合わないので残る。
pub(crate) fn tidy(text: &str) -> String {
    let outside: BTreeSet<usize> = outside_quotes(text).map(|(index, _)| index).collect();
    let is_operator = |c: Option<char>| c.is_some_and(|c| "+-*/^&=<>,".contains(c));
    let mut result = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let quoted = !outside.contains(&at);
        if !quoted && is_word(c) {
            let word = &text[at..at + word_end(&text[at..])];
            at += word.len();
            // エンジンは真偽の値を小文字で返す。
            match word {
                "true" | "false" if !text[at..].starts_with('!') => {
                    result.push_str(&word.to_ascii_uppercase());
                }
                _ => result.push_str(word),
            }
            continue;
        }
        at += c.len_utf8();
        let next = text[at..].chars().next();
        let extra =
            c == ' ' && !quoted && (is_operator(result.chars().last()) || is_operator(next));
        if !extra {
            result.push(c);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_to_lost_sheets_become_errors() {
        for (from, to) in [
            ("=__FZ_MISSING_SHEET__Sheet2!A1 + 1", "=#REF! + 1"),
            ("=SUM('__FZ_MISSING_SHEET__売上 表'!$A$1:B2, C1)", "=SUM(#REF!, C1)"),
            ("=A1", "=A1"),
        ] {
            assert_eq!(lost_sheets(from), to);
        }
    }

    #[test]
    fn spaces_and_line_breaks_are_kept() {
        let mut book = Book::new();
        let at = Pos::new(3, 2);
        let shown = |book: &Book, at| match book.cell(0, at).content {
            Content::Formula(text) => text,
            other => panic!("{other:?}"),
        };
        let text = "=if(A1 > 1,\n  sum( A1:A2 ),\r\n \"a  b\"\"\n\" )";
        book.type_text(0, at, text).unwrap();
        let kept = "=IF(A1 > 1,\n  SUM( A1:A2 ),\r\n \"a  b\"\"\n\" )";
        assert_eq!(shown(&book, at), kept);
        // 行を足すと、場所と参照だけが変わる。
        book.insert(0, Axis::Rows, 1, 2).unwrap();
        let moved = kept.replace("A1", "A3").replace("A2", "A4");
        assert_eq!(shown(&book, Pos::new(5, 2)), moved);
        book.undo().unwrap();
        assert_eq!(shown(&book, at), kept);
        book.type_text(0, at, "=A1").unwrap();
        assert_eq!(shown(&book, at), "=A1");
        book.undo().unwrap();
        assert_eq!(shown(&book, at), kept);
        book.delete(0, Axis::Rows, 1, 1).unwrap();
        assert!(!shown(&book, Pos::new(2, 2)).is_empty());
        // なくてもよいかっこがあっても、改行は消えない。
        for text in ["=(A1*B1)+\n C1", "=((A1+B1) )*\nC1", "=( (A1) )", "= -(A1)\n"] {
            book.type_text(0, at, text).unwrap();
            assert_eq!(shown(&book, at), text);
        }
        // 形が違えば、写さない。
        assert_eq!(respaced("= A1", "=A1+1"), None);
        assert_eq!(respaced("= Old!A1", "='New one'!A1").as_deref(), Some("= 'New one'!A1"));
    }

    #[test]
    fn tidy_keeps_text_and_intersections() {
        for (from, to) in [
            ("=A1 * 2 + 1", "=A1*2+1"),
            ("=IF(A1 >= 1, \"a + b\", 'x - y'!A1)", "=IF(A1>=1,\"a + b\",'x - y'!A1)"),
            ("=SUM(A1:B3 B2:C4)", "=SUM(A1:B3 B2:C4)"),
        ] {
            assert_eq!(tidy(from), to);
        }
    }
}
