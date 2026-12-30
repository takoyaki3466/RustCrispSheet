//! シートごとの書式・結合・フィルター・枠の固定・条件付き書式・入力規則と、
//! ブック全体のグラフを `Book` と履歴につなぐ。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, OnceLock};

use crate::address::{Axis, MAX_COLUMNS, MAX_ROWS, Pos};
use crate::book::{Book, Cell, EditError, Result, Used, check_formula, same_name};
use crate::chart::{self, Chart};
use crate::condition;
use crate::figure::{self, Figure};
use crate::filter::{self, Filter};
use crate::find;
use crate::history::{Change, Edit, Step};
use crate::layout::{Area, Layout, Structure};
use crate::note::{self, Note, Notes};
use crate::pivot::{self, Pivot, Source};
use crate::print::PrintSetup;
use crate::refs;
use crate::sizes::Sizes;
use crate::sort;
use crate::style::{Border, CellStyle, MergeError, Merges, StylePatch, StyleSheet, normalize_area};
use crate::table::{self, Table};
use crate::validation::{self, ListSource};
use crate::value::{Content, Value};

/// 枠の固定（先頭から固定する行数と列数）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frozen {
    pub rows: u32,
    pub columns: u32,
}

impl Frozen {
    pub const fn new(rows: u32, columns: u32) -> Self {
        Self { rows, columns }
    }

    pub fn is_empty(self) -> bool {
        self.rows == 0 && self.columns == 0
    }

    fn insert_lines(&mut self, axis: Axis, at: u32, count: u32) {
        if at == 0 || count == 0 {
            return;
        }
        match axis {
            Axis::Rows if self.rows > 0 && at <= self.rows => {
                self.rows = self.rows.saturating_add(count).min(MAX_ROWS);
            }
            Axis::Columns if self.columns > 0 && at <= self.columns => {
                self.columns = self.columns.saturating_add(count).min(MAX_COLUMNS);
            }
            _ => {}
        }
    }

    fn delete_lines(&mut self, axis: Axis, at: u32, count: u32) {
        if at == 0 || count == 0 {
            return;
        }
        let end = at.saturating_add(count).saturating_sub(1);
        match axis {
            Axis::Rows if self.rows > 0 && at <= self.rows => {
                self.rows -= end.min(self.rows) - at + 1;
            }
            Axis::Columns if self.columns > 0 && at <= self.columns => {
                self.columns -= end.min(self.columns) - at + 1;
            }
            _ => {}
        }
    }
}

/// グラフを識別する安定した番号。追加のたびに新しい番号が付き、シート操作でも変わらない。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChartId(u64);

impl ChartId {
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ChartId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// 番号とグラフの組。
#[derive(Clone, Debug, PartialEq)]
pub struct ChartEntry {
    pub id: ChartId,
    pub chart: Chart,
}

/// 1シート分の書式・結合・フィルター・枠の固定・条件付き書式・入力規則・寸法。
/// 履歴が前後の姿を持てるよう、複製は `Arc` の参照数だけで済む。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SheetExtras {
    pub style: StyleSheet,
    pub merges: Merges,
    pub filter: Option<Arc<Filter>>,
    pub frozen: Frozen,
    pub conditions: Arc<Vec<condition::Rule>>,
    pub validations: Arc<validation::Rules>,
    pub sizes: Sizes,
    pub notes: Arc<Notes>,
    pub tables: Arc<Vec<Table>>,
    pub print: Arc<PrintSetup>,
    pub figures: Arc<Vec<Figure>>,
    pub pivots: Arc<Vec<Pivot>>,
}

impl SheetExtras {
    pub fn new() -> Self {
        Self::default()
    }

    /// 標準の書体と寸法だけを、同じブックのシートに合わせた空の設定。
    fn blank_like(other: &Self) -> Self {
        let sizes = &other.sizes;
        Self {
            style: StyleSheet::with_default((*other.style.default_style()).clone()),
            sizes: Sizes::with_defaults(sizes.default_width(), sizes.default_height()),
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.style.is_empty()
            && self.merges.is_empty()
            && self.filter.is_none()
            && self.frozen.is_empty()
            && self.conditions.is_empty()
            && self.validations.entries().is_empty()
            && self.sizes == Sizes::default()
            && self.notes.is_empty()
            && self.tables.is_empty()
            && *self.print == PrintSetup::default()
            && self.figures.is_empty()
            && self.pivots.is_empty()
    }

    pub fn style(&self) -> &StyleSheet {
        &self.style
    }

    pub fn merges(&self) -> &Merges {
        &self.merges
    }

    pub fn filter(&self) -> Option<&Filter> {
        self.filter.as_deref()
    }

    pub fn frozen(&self) -> Frozen {
        self.frozen
    }

    pub fn conditions(&self) -> &[condition::Rule] {
        &self.conditions
    }

    pub fn validations(&self) -> &validation::Rules {
        &self.validations
    }

    pub fn sizes(&self) -> &Sizes {
        &self.sizes
    }
}

/// セルの結合を断る理由。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeCellsError {
    NoSuchSheet,
    Merge(MergeError),
    /// 左上以外のセルに中身があるため、確認なしでは結合しない。`count` は消えるセルの数。
    HasValues {
        count: usize,
    },
    Edit(EditError),
}

impl fmt::Display for MergeCellsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MergeCellsError::NoSuchSheet => f.write_str("シートがありません"),
            MergeCellsError::Merge(error) => error.fmt(f),
            MergeCellsError::HasValues { count } => {
                write!(f, "左上以外の{count}個のセルに中身があります。結合すると消えます")
            }
            MergeCellsError::Edit(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for MergeCellsError {}

impl From<MergeError> for MergeCellsError {
    fn from(error: MergeError) -> Self {
        MergeCellsError::Merge(error)
    }
}

impl From<EditError> for MergeCellsError {
    fn from(error: EditError) -> Self {
        MergeCellsError::Edit(error)
    }
}

/// 並べ替えの実行に失敗した理由。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SortExecError {
    Sort(sort::SortError),
    Edit(EditError),
}

impl fmt::Display for SortExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SortExecError::Sort(error) => error.fmt(f),
            SortExecError::Edit(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SortExecError {}

impl From<sort::SortError> for SortExecError {
    fn from(error: sort::SortError) -> Self {
        SortExecError::Sort(error)
    }
}

impl From<EditError> for SortExecError {
    fn from(error: EditError) -> Self {
        SortExecError::Edit(error)
    }
}

/// ブック全体の付加情報。`Arc` により履歴への複製を軽く保つ。
#[derive(Clone, Debug)]
pub(crate) struct BookExtras {
    pub sheets: Arc<Vec<SheetExtras>>,
    pub charts: Arc<Vec<ChartEntry>>,
    pub next_chart_id: u64,
}

impl BookExtras {
    pub fn new(sheet_count: usize) -> Self {
        Self {
            sheets: Arc::new(vec![SheetExtras::new(); sheet_count]),
            charts: Arc::new(Vec::new()),
            next_chart_id: 1,
        }
    }

    pub(crate) fn snapshot(&self) -> BookSnapshot {
        BookSnapshot { sheets: Arc::clone(&self.sheets), charts: Arc::clone(&self.charts) }
    }

    fn restore(&mut self, snapshot: &BookSnapshot) {
        self.sheets = Arc::clone(&snapshot.sheets);
        self.charts = Arc::clone(&snapshot.charts);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BookSnapshot {
    pub sheets: Arc<Vec<SheetExtras>>,
    pub charts: Arc<Vec<ChartEntry>>,
}

/// 付加情報の1回の変更。
#[derive(Clone, Debug)]
pub(crate) enum ExtrasEdit {
    Sheet { sheet: usize, before: Box<SheetExtras>, after: Box<SheetExtras> },
    Charts { before: Arc<Vec<ChartEntry>>, after: Arc<Vec<ChartEntry>> },
    Book { before: BookSnapshot, after: BookSnapshot },
}

fn empty_extras() -> &'static SheetExtras {
    static EMPTY: OnceLock<SheetExtras> = OnceLock::new();
    EMPTY.get_or_init(SheetExtras::new)
}

/// 並べ替え時にセル単位で全行の書式を調べる上限。これを超える範囲は動いた行だけを扱う。
const FULL_STYLE_SORT_LIMIT: u64 = 50_000;

impl Book {
    // ---- 読む ----

    /// いまの内容を表す版番号。変更ごとに増え、元に戻す・やり直すで正確にその時点の値に戻る。
    pub fn revision(&self) -> u64 {
        self.history.revision()
    }

    pub fn extras(&self, sheet: usize) -> &SheetExtras {
        self.extras.sheets.get(sheet).unwrap_or_else(|| empty_extras())
    }

    pub fn style(&self, sheet: usize) -> &StyleSheet {
        self.extras(sheet).style()
    }

    pub fn merges(&self, sheet: usize) -> &Merges {
        self.extras(sheet).merges()
    }

    pub fn filter(&self, sheet: usize) -> Option<&Filter> {
        self.extras(sheet).filter()
    }

    /// 隠れている行番号。フィルターの条件に合わない行と、隠すと決めた行。
    pub fn hidden_rows(&self, sheet: usize) -> BTreeSet<u32> {
        let mut rows =
            self.filter(sheet).map_or_else(BTreeSet::new, |filter| filter.hidden_rows(self, sheet));
        rows.extend(self.sizes(sheet).hidden_rows());
        rows
    }

    pub fn sizes(&self, sheet: usize) -> &Sizes {
        self.extras(sheet).sizes()
    }

    pub fn frozen(&self, sheet: usize) -> Frozen {
        self.extras(sheet).frozen()
    }

    pub fn conditions(&self, sheet: usize) -> &[condition::Rule] {
        self.extras(sheet).conditions()
    }

    pub fn validations(&self, sheet: usize) -> &validation::Rules {
        self.extras(sheet).validations()
    }

    pub fn print(&self, sheet: usize) -> &PrintSetup {
        &self.extras(sheet).print
    }

    /// 印刷の設定を変える。
    pub fn set_print(&mut self, sheet: usize, setup: PrintSetup) -> Result<()> {
        self.data(sheet)?;
        self.update_sheet_extras(sheet, "印刷の設定", |extras| {
            if *extras.print != setup {
                extras.print = Arc::new(setup);
            }
        })
    }

    pub fn notes(&self, sheet: usize) -> &Notes {
        &self.extras(sheet).notes
    }

    /// コメントを付けるか、変えるか、消す（`None`）。返信つきのものは変えられない。
    pub fn set_note(&mut self, sheet: usize, at: Pos, note: Option<Note>) -> Result<()> {
        self.data(sheet)?;
        if !at.is_valid() {
            return Err(EditError::OutOfRange);
        }
        let old = self.notes(sheet).get(&at);
        if old.is_some_and(|old| old.thread) {
            return Err(EditError::Note("返信つきのコメントは、Excel で直してください"));
        }
        let label = match (old, &note) {
            (_, None) => "コメントの削除",
            (None, Some(_)) => "コメントの追加",
            (Some(_), Some(_)) => "コメントの変更",
        };
        self.update_sheet_extras(sheet, label, |extras| {
            let notes = Arc::make_mut(&mut extras.notes);
            match note {
                Some(note) => drop(notes.insert(at, note)),
                None => drop(notes.remove(&at)),
            }
        })
    }

    pub fn charts(&self) -> &[ChartEntry] {
        &self.extras.charts
    }

    pub fn chart(&self, id: ChartId) -> Option<&Chart> {
        self.extras.charts.iter().find(|entry| entry.id == id).map(|entry| &entry.chart)
    }

    pub fn sheet_charts(&self, sheet: usize) -> impl Iterator<Item = &ChartEntry> {
        self.extras.charts.iter().filter(move |entry| entry.chart.sheet == sheet)
    }

    // ---- 書式・罫線 ----

    pub fn apply_style(&mut self, sheet: usize, area: Area, patch: &StylePatch) -> Result<()> {
        self.data(sheet)?;
        let area = normalize_area(area).ok_or(EditError::OutOfRange)?;
        if patch.is_empty() {
            return Ok(());
        }
        self.update_sheet_extras(sheet, "書式の変更", |extras| {
            extras.style.apply(area, patch);
        })
    }

    pub fn set_outer_border(&mut self, sheet: usize, area: Area, border: Border) -> Result<()> {
        self.data(sheet)?;
        let area = normalize_area(area).ok_or(EditError::OutOfRange)?;
        self.update_sheet_extras(sheet, "外枠の罫線", |extras| {
            extras.style.set_outer_border(area, border);
        })
    }

    pub fn set_grid_borders(&mut self, sheet: usize, area: Area, border: Border) -> Result<()> {
        self.data(sheet)?;
        let area = normalize_area(area).ok_or(EditError::OutOfRange)?;
        self.update_sheet_extras(sheet, "格子の罫線", |extras| {
            extras.style.set_grid_borders(area, border);
        })
    }

    // ---- 結合・解除 ----

    /// 範囲を結合する。左上以外に中身のあるセルがあれば、その個数を返して断る。
    pub fn merge_cells(
        &mut self,
        sheet: usize,
        area: Area,
    ) -> std::result::Result<Area, MergeCellsError> {
        self.merge_cells_inner(sheet, area, false)
    }

    /// 左上以外の中身を消したうえで範囲を結合する。消去と結合は1回の「元に戻す」で戻る。
    pub fn merge_cells_clearing(
        &mut self,
        sheet: usize,
        area: Area,
    ) -> std::result::Result<Area, MergeCellsError> {
        self.merge_cells_inner(sheet, area, true)
    }

    fn merge_cells_inner(
        &mut self,
        sheet: usize,
        area: Area,
        clear_non_empty: bool,
    ) -> std::result::Result<Area, MergeCellsError> {
        self.data(sheet).map_err(|_| MergeCellsError::NoSuchSheet)?;
        let before = self.extras(sheet).clone();
        let mut after = before.clone();
        let merged = after.merges.add(area)?;
        if self.tables(sheet).iter().any(|table| table::overlaps(table.area, merged)) {
            return Err(EditError::Table("テーブルの中のセルは結合できません").into());
        }

        let non_empty = self.non_empty_in_area_except(sheet, merged, merged.first);
        if !clear_non_empty && !non_empty.is_empty() {
            return Err(MergeCellsError::HasValues { count: non_empty.len() });
        }

        let mut edits = Vec::new();
        if !non_empty.is_empty() {
            let changes = non_empty
                .into_iter()
                .map(|(at, before_cell)| {
                    let after_cell =
                        Cell { content: Content::Empty, format: before_cell.format.clone() };
                    Change { at, before: before_cell, after: after_cell }
                })
                .collect();
            edits.push(Edit::Cells { sheet, changes });
        }
        edits.push(Edit::Extras(ExtrasEdit::Sheet {
            sheet,
            before: before.into(),
            after: after.into(),
        }));
        self.perform_many("セルの結合", edits)?;
        Ok(merged)
    }

    /// 指定範囲と重なる結合を解除し、解除した結合の一覧を返す。
    pub fn unmerge_cells(&mut self, sheet: usize, area: Area) -> Result<Vec<Area>> {
        self.data(sheet)?;
        let area = normalize_area(area).ok_or(EditError::OutOfRange)?;
        let before = self.extras(sheet).clone();
        let mut after = before.clone();
        let removed = after.merges.remove(area);
        if removed.is_empty() {
            return Ok(Vec::new());
        }
        let edit =
            Edit::Extras(ExtrasEdit::Sheet { sheet, before: before.into(), after: after.into() });
        self.perform_many("セルの結合解除", vec![edit])?;
        Ok(removed)
    }

    // ---- フィルター ----

    pub fn set_filter(&mut self, sheet: usize, filter: Option<Filter>) -> Result<()> {
        self.data(sheet)?;
        if self.filter(sheet) == filter.as_ref() {
            return Ok(());
        }
        if let Some(area) = filter.as_ref().map(Filter::area)
            && let Some(table) =
                self.tables(sheet).iter().find(|table| table::overlaps(table.area, area))
            && !(table.header && table.filter_area() == area)
        {
            return Err(EditError::Table(if table.header {
                "テーブルの一部だけには、フィルターを付けられません"
            } else {
                "見出しのないテーブルには、フィルターを付けられません"
            }));
        }
        let label =
            if filter.is_some() { "フィルターの設定" } else { "フィルターの解除" };
        let next = filter.map(Arc::new);
        self.update_sheet_extras(sheet, label, |extras| {
            // フィルターを外したら、その範囲の行をすべて見せる。
            if let (None, Some(old)) = (&next, &extras.filter) {
                let area = old.area();
                extras.sizes.set_hidden(Axis::Rows, area.first.row, area.last.row, false);
            }
            extras.filter = next;
        })
    }

    pub fn clear_filter(&mut self, sheet: usize) -> Result<()> {
        self.set_filter(sheet, None)
    }

    pub fn set_filter_condition(
        &mut self,
        sheet: usize,
        column: u32,
        condition: Option<filter::Condition>,
    ) -> Result<()> {
        self.data(sheet)?;
        let Some(current) = self.filter(sheet) else {
            return Err(EditError::OutOfRange);
        };
        let mut next = current.clone();
        let label = match condition {
            Some(cond) => {
                if !next.set_condition(column, cond) {
                    return Err(EditError::OutOfRange);
                }
                "フィルター条件の変更"
            }
            None => {
                let area = current.area();
                if !(area.first.column..=area.last.column).contains(&column) {
                    return Err(EditError::OutOfRange);
                }
                next.clear_condition(column);
                "フィルター条件の解除"
            }
        };
        if &next == current {
            return Ok(());
        }
        let next = Some(Arc::new(next));
        self.update_sheet_extras(sheet, label, |extras| {
            extras.filter = next;
        })
    }

    // ---- 枠の固定 ----

    pub fn set_frozen(&mut self, sheet: usize, frozen: Frozen) -> Result<()> {
        self.data(sheet)?;
        if frozen.rows > MAX_ROWS || frozen.columns > MAX_COLUMNS {
            return Err(EditError::OutOfRange);
        }
        let label = if frozen.is_empty() { "枠の固定を解除" } else { "枠の固定" };
        self.update_sheet_extras(sheet, label, |extras| {
            extras.frozen = frozen;
        })
    }

    // ---- 寸法 ----

    /// 列の幅・行の高さと、隠した行・列を変える。
    pub fn set_sizes(&mut self, sheet: usize, label: &'static str, sizes: Sizes) -> Result<()> {
        self.data(sheet)?;
        self.update_sheet_extras(sheet, label, |extras| extras.sizes = sizes)
    }

    // ---- 行の高さの自動調整 ----

    /// 行の高さを測り直す必要があるか。
    pub fn needs_fit(&self) -> bool {
        self.needs_fit
    }

    /// 折り返しなどに合わせて高さを決め直すべき行を、シートごとに昇順で返す。
    pub fn rows_to_fit(&self) -> Vec<(usize, Vec<u32>)> {
        if !self.needs_fit {
            return Vec::new();
        }
        let mut found = self.unfit.clone();
        if self.unmeasured {
            for (sheet, rows) in self.rows_to_fit_after_load() {
                found.entry(sheet).or_default().extend(rows);
            }
        }
        found
            .into_iter()
            .filter(|(_, rows)| !rows.is_empty())
            .map(|(sheet, rows)| (sheet, rows.into_iter().collect()))
            .collect()
    }

    /// 高さを合わせる行を控える。測る前に次の変更が来ても、位置を合わせて残す。
    pub(crate) fn mark_unfit(&mut self, edits: &[Edit]) {
        self.needs_fit = true;
        self.unfit_steps += 1;
        let mut found = std::mem::take(&mut self.unfit);
        let mut moved = false;
        for change in edits.iter().filter_map(Edit::structure) {
            move_unfit(&mut found, &change);
            moved = true;
        }
        // 行・列・シートを動かしただけなら、中身と幅は変わらない。
        if !moved {
            edits.iter().for_each(|edit| self.collect_fit_rows(edit, &mut found));
        }
        self.unfit = found;
    }

    pub(crate) fn clear_unfit(&mut self) {
        self.needs_fit = false;
        self.unmeasured = false;
        self.unfit_steps = 0;
        self.unfit.clear();
    }

    /// 元に戻した操作が、前の操作の分も一緒に合わせていたら、その行を測り直す。
    pub(crate) fn mark_undone(&mut self, step: &Step) {
        self.clear_unfit();
        let mut rows = step.refit.clone();
        for change in step.edits.iter().rev().filter_map(Edit::inverse_structure) {
            move_unfit(&mut rows, &change);
        }
        self.needs_fit = !rows.is_empty();
        self.unfit = rows;
    }

    fn collect_fit_rows(&self, edit: &Edit, found: &mut Unfit) {
        match edit {
            Edit::Cells { sheet, changes } if *sheet < self.sheets.len() => {
                let style = self.style(*sheet);
                if style.is_empty() {
                    return;
                }
                let sizes = self.sizes(*sheet);
                let rows = found.entry(*sheet).or_default();
                for change in changes {
                    let row = change.at.row;
                    if !sizes.is_manual_row(row)
                        && !rows.contains(&row)
                        && style.get(change.at).wrap
                    {
                        rows.insert(row);
                    }
                }
            }
            Edit::Extras(ExtrasEdit::Sheet { sheet, before, after })
                if *sheet < self.sheets.len() =>
            {
                let rows = found.entry(*sheet).or_default();
                self.collect_extras_fit_rows(*sheet, before, after, rows);
            }
            Edit::Extras(ExtrasEdit::Book { before, after })
                if !Arc::ptr_eq(&before.sheets, &after.sheets) =>
            {
                let sheets = before.sheets.iter().zip(after.sheets.iter());
                for (sheet, (before, after)) in sheets.enumerate().take(self.sheets.len()) {
                    let rows = found.entry(sheet).or_default();
                    self.collect_extras_fit_rows(sheet, before, after, rows);
                }
            }
            _ => {}
        }
    }

    /// 測った行の高さを入れ、直前の履歴に書き足す。版番号とやり直しの一覧は変えない。
    pub fn fit_rows(&mut self, heights: &[(usize, u32, f32)]) {
        let shared = self.unfit_steps > 1;
        self.clear_unfit();
        let mut by_sheet: BTreeMap<usize, Vec<(u32, f32)>> = BTreeMap::new();
        for &(sheet, row, height) in heights {
            if sheet < self.sheets.len() {
                by_sheet.entry(sheet).or_default().push((row, height));
            }
        }
        let mut edits = Vec::new();
        for (sheet, rows) in by_sheet {
            let before = self.extras(sheet).clone();
            let mut after = before.clone();
            for (row, height) in rows {
                after.sizes.fit_row(row, height);
            }
            if after == before {
                continue;
            }
            if let Some(slot) = Arc::make_mut(&mut self.extras.sheets).get_mut(sheet) {
                *slot = after.clone();
            }
            edits.push(Edit::Extras(ExtrasEdit::Sheet {
                sheet,
                before: before.into(),
                after: after.into(),
            }));
        }
        if !edits.is_empty()
            && let Some(step) = self.history.last_mut()
        {
            step.edits.extend(edits);
            if shared {
                for &(sheet, row, _) in heights {
                    step.refit.entry(sheet).or_default().insert(row);
                }
            }
        }
    }

    // ---- 読み込み ----

    /// ファイルから読んだ書式などとグラフを入れる。履歴には残さない。
    /// 読み込んだグラフの番号を、順に返す。
    pub fn load_extras(&mut self, sheets: Vec<SheetExtras>, charts: Vec<Chart>) -> Vec<ChartId> {
        let mut sheets = sheets;
        sheets.resize(self.sheets.len(), SheetExtras::new());
        self.extras = BookExtras::new(0);
        self.extras.sheets = Arc::new(sheets);
        let mut entries = Vec::new();
        for chart in charts {
            if self.check_chart_sheets(&chart).is_ok() {
                entries.push(ChartEntry { id: ChartId(self.extras.next_chart_id), chart });
            }
            self.extras.next_chart_id += 1;
        }
        let last = self.extras.next_chart_id;
        self.extras.charts = Arc::new(entries);
        self.needs_fit = true;
        self.unmeasured = true;
        (1..last).map(ChartId).collect()
    }

    // ---- 条件付き書式 ----

    pub fn add_condition(&mut self, sheet: usize, rule: condition::Rule) -> Result<usize> {
        self.data(sheet)?;
        check_condition_rule(&rule)?;
        let index = self.conditions(sheet).len();
        self.update_sheet_extras(sheet, "条件付き書式の追加", |extras| {
            Arc::make_mut(&mut extras.conditions).push(rule);
        })?;
        Ok(index)
    }

    pub fn update_condition(
        &mut self,
        sheet: usize,
        index: usize,
        rule: condition::Rule,
    ) -> Result<()> {
        self.data(sheet)?;
        check_condition_rule(&rule)?;
        if index >= self.conditions(sheet).len() {
            return Err(EditError::OutOfRange);
        }
        self.update_sheet_extras(sheet, "条件付き書式の変更", |extras| {
            Arc::make_mut(&mut extras.conditions)[index] = rule;
        })
    }

    pub fn remove_condition(&mut self, sheet: usize, index: usize) -> Result<condition::Rule> {
        self.data(sheet)?;
        if index >= self.conditions(sheet).len() {
            return Err(EditError::OutOfRange);
        }
        let removed = self.conditions(sheet)[index].clone();
        self.update_sheet_extras(sheet, "条件付き書式の削除", |extras| {
            Arc::make_mut(&mut extras.conditions).remove(index);
        })?;
        Ok(removed)
    }

    // ---- 入力規則 ----

    pub fn set_validation(
        &mut self,
        sheet: usize,
        area: Area,
        rule: validation::Rule,
    ) -> Result<()> {
        self.data(sheet)?;
        let area = normalize_area(area).ok_or(EditError::OutOfRange)?;
        self.update_sheet_extras(sheet, "入力規則の設定", |extras| {
            Arc::make_mut(&mut extras.validations).set(area, rule);
        })
    }

    pub fn clear_validation(&mut self, sheet: usize, area: Area) -> Result<()> {
        self.data(sheet)?;
        let area = normalize_area(area).ok_or(EditError::OutOfRange)?;
        self.update_sheet_extras(sheet, "入力規則の解除", |extras| {
            Arc::make_mut(&mut extras.validations).clear(area);
        })
    }

    // ---- グラフ ----

    pub fn add_chart(&mut self, chart: Chart) -> Result<ChartId> {
        self.check_chart_sheets(&chart)?;
        let id = ChartId(self.extras.next_chart_id);
        self.extras.next_chart_id += 1;
        let before = Arc::clone(&self.extras.charts);
        let mut after_vec = (*before).clone();
        after_vec.push(ChartEntry { id, chart });
        let after = Arc::new(after_vec);
        let edit = Edit::Extras(ExtrasEdit::Charts { before, after });
        self.perform_many("グラフの追加", vec![edit])?;
        Ok(id)
    }

    pub fn update_chart(&mut self, id: ChartId, chart: Chart) -> Result<()> {
        self.check_chart_sheets(&chart)?;
        let Some(pos) = self.extras.charts.iter().position(|entry| entry.id == id) else {
            return Err(EditError::OutOfRange);
        };
        if self.extras.charts[pos].chart == chart {
            return Ok(());
        }
        let before = Arc::clone(&self.extras.charts);
        let mut after_vec = (*before).clone();
        after_vec[pos].chart = chart;
        let after = Arc::new(after_vec);
        let edit = Edit::Extras(ExtrasEdit::Charts { before, after });
        self.perform_many("グラフの変更", vec![edit])
    }

    pub fn remove_chart(&mut self, id: ChartId) -> Result<Chart> {
        let Some(pos) = self.extras.charts.iter().position(|entry| entry.id == id) else {
            return Err(EditError::OutOfRange);
        };
        let before = Arc::clone(&self.extras.charts);
        let mut after_vec = (*before).clone();
        let removed = after_vec.remove(pos).chart;
        let after = Arc::new(after_vec);
        let edit = Edit::Extras(ExtrasEdit::Charts { before, after });
        self.perform_many("グラフの削除", vec![edit])?;
        Ok(removed)
    }

    // ---- 並べ替え ----

    /// 範囲を並べ替え、値と一緒にセルの書式も行について動かす。
    pub fn sort(
        &mut self,
        sheet: usize,
        area: Area,
        keys: &[sort::Key],
        options: sort::Options,
    ) -> std::result::Result<(), SortExecError> {
        self.sort_inner(sheet, area, keys, options, false)
    }

    /// 範囲と重なる結合を解除してから並べ替える。解除と並べ替えは1回の「元に戻す」で戻る。
    pub fn sort_unmerging(
        &mut self,
        sheet: usize,
        area: Area,
        keys: &[sort::Key],
        options: sort::Options,
    ) -> std::result::Result<(), SortExecError> {
        self.sort_inner(sheet, area, keys, options, true)
    }

    /// 結合セルを保ったまま範囲を並べ替える。
    /// 値・結合・書式とも1回の「元に戻す」で完全に戻る。
    pub fn sort_merged(
        &mut self,
        sheet: usize,
        area: Area,
        keys: &[sort::Key],
        options: sort::Options,
    ) -> std::result::Result<(), SortExecError> {
        let planned = sort::plan_merged(self, sheet, area, keys, options, self.merges(sheet))?;
        let changes = self.validated_changes(sheet, planned.plan.cells.clone())?;

        let before_extras = self.extras(sheet).clone();
        let mut after_extras = before_extras.clone();
        permute_styles(before_extras.style(), &mut after_extras.style, &planned.plan);
        if planned.plan.area.first.row < planned.plan.area.last.row {
            after_extras.merges.remove(planned.plan.area);
            for merged in planned.merges {
                let _ = after_extras.merges.add(merged);
            }
        }
        permute_notes(&mut after_extras, &planned.plan);
        let extras_changed = after_extras != before_extras;

        if changes.is_empty() && !extras_changed {
            return Ok(());
        }

        let mut edits = Vec::new();
        if !changes.is_empty() {
            edits.push(Edit::Cells { sheet, changes });
        }
        if extras_changed {
            edits.push(Edit::Extras(ExtrasEdit::Sheet {
                sheet,
                before: before_extras.into(),
                after: after_extras.into(),
            }));
        }
        self.perform_many("並べ替え", edits)?;
        Ok(())
    }

    /// 結合セルを保って並べ替えたとき、行が離れて元の形に戻せなくなる結合（元の場所）を調べる。
    pub fn sort_breaks(
        &self,
        sheet: usize,
        area: Area,
        keys: &[sort::Key],
        options: sort::Options,
    ) -> std::result::Result<Vec<Area>, SortExecError> {
        let planned = sort::plan_merged(self, sheet, area, keys, options, self.merges(sheet))?;
        Ok(planned.breaks)
    }

    fn sort_inner(
        &mut self,
        sheet: usize,
        area: Area,
        keys: &[sort::Key],
        options: sort::Options,
        unmerge: bool,
    ) -> std::result::Result<(), SortExecError> {
        let mut merges = self.merges(sheet).clone();
        if unmerge && let Some(area) = normalize_area(area) {
            merges.remove(area);
        }
        let planned = sort::plan(self, sheet, area, keys, options, &merges)?;
        let changes = self.validated_changes(sheet, planned.cells.clone())?;

        let before_extras = self.extras(sheet).clone();
        let mut after_extras = before_extras.clone();
        permute_styles(before_extras.style(), &mut after_extras.style, &planned);
        after_extras.merges = merges;
        permute_notes(&mut after_extras, &planned);
        let extras_changed = after_extras != before_extras;

        if changes.is_empty() && !extras_changed {
            return Ok(());
        }

        let mut edits = Vec::new();
        if !changes.is_empty() {
            edits.push(Edit::Cells { sheet, changes });
        }
        if extras_changed {
            edits.push(Edit::Extras(ExtrasEdit::Sheet {
                sheet,
                before: before_extras.into(),
                after: after_extras.into(),
            }));
        }
        self.perform_many("並べ替え", edits)?;
        Ok(())
    }

    // ---- 置換 ----

    /// 1つのセルを置換する。一致しないか内容が変わらなければ `false`。
    pub fn replace_cell(
        &mut self,
        sheet: usize,
        at: Pos,
        query: &str,
        replacement: &str,
        options: find::Options,
    ) -> Result<bool> {
        self.data(sheet)?;
        if !at.is_valid() {
            return Err(EditError::OutOfRange);
        }
        let Some(after) = find::replace_cell(self, sheet, at, query, replacement, options) else {
            return Ok(false);
        };
        if after == self.cell(sheet, at) {
            return Ok(false);
        }
        self.set_cells(sheet, "置換", vec![(at, after)])?;
        Ok(true)
    }

    /// 範囲またはブック全体を一括で置換し、変わったセルの数を返す。
    /// 複数シートにわたっても1回の「元に戻す」で戻り、1つでも誤りがあれば何も変えない。
    pub fn replace_all(
        &mut self,
        scope: find::Scope,
        query: &str,
        replacement: &str,
        options: find::Options,
    ) -> Result<usize> {
        match scope {
            find::Scope::Area { sheet, area } => {
                self.data(sheet)?;
                normalize_area(area).ok_or(EditError::OutOfRange)?;
            }
            find::Scope::Sheet(sheet) => {
                self.data(sheet)?;
            }
            find::Scope::Book => {}
        }
        let planned = find::replace_all(self, scope, query, replacement, options);
        let mut edits = Vec::new();
        let mut count = 0usize;
        for (sheet, cells) in planned {
            let changes = self.validated_changes(sheet, cells)?;
            if !changes.is_empty() {
                count += changes.len();
                edits.push(Edit::Cells { sheet, changes });
            }
        }
        if edits.is_empty() {
            return Ok(0);
        }
        self.perform_many("すべて置換", edits)?;
        Ok(count)
    }

    // ---- book.rs から呼ばれる内部フック ----

    /// 新しく改行が入った文字セルに、折り返し表示をまとめて当てる変更を作る。
    pub(crate) fn auto_wrap_edit(&self, sheet: usize, changes: &[Change]) -> Option<ExtrasEdit> {
        let has_newline =
            |content: &Content| matches!(content, Content::Text(text) if text.contains('\n'));
        let style = self.style(sheet);
        let targets: Vec<Pos> = changes
            .iter()
            .filter(|change| {
                !has_newline(&change.before.content)
                    && has_newline(&change.after.content)
                    && !style.get(change.at).wrap
            })
            .map(|change| change.at)
            .collect();
        if targets.is_empty() {
            return None;
        }
        let before = self.extras(sheet).clone();
        let mut after = before.clone();
        let patch = StylePatch { wrap: Some(true), ..Default::default() };
        for at in targets {
            after.style.apply(Area::cell(at), &patch);
        }
        Some(ExtrasEdit::Sheet { sheet, before: before.into(), after: after.into() })
    }

    /// 書式が、セルの折り返しだけか。何もないときも `true`。改行を入れると自動で付き、消しても残る。
    pub fn has_only_wrap(&self, sheet: usize) -> bool {
        let style = self.style(sheet);
        let wrapped = CellStyle { wrap: true, ..CellStyle::default() };
        *style.default_style() == CellStyle::default()
            && style.row_styles().is_empty()
            && style.styled_columns().is_empty()
            && style.cell_styles().values().all(|look| **look == wrapped)
    }

    pub(crate) fn prepare_extras_for(&self, edit: &Edit) -> Option<ExtrasEdit> {
        let structure = edit.structure()?;
        let before = self.extras.snapshot();
        let names: Vec<String> = self.sheets.iter().map(|s| s.name.clone()).collect();
        let after = apply_structure_to_snapshot(&before, &names, &structure);
        let structural_sheet_change = matches!(
            structure,
            Structure::AddSheet { .. }
                | Structure::DeleteSheet { .. }
                | Structure::MoveSheet { .. }
        );
        if !structural_sheet_change && after == before {
            return None;
        }
        Some(ExtrasEdit::Book { before, after })
    }

    pub(crate) fn apply_extras(&mut self, edit: &ExtrasEdit) {
        match edit {
            ExtrasEdit::Sheet { sheet, after, .. } => {
                Arc::make_mut(&mut self.extras.sheets)[*sheet] = (**after).clone();
            }
            ExtrasEdit::Charts { after, .. } => {
                self.extras.charts = Arc::clone(after);
            }
            ExtrasEdit::Book { after, .. } => {
                self.extras.restore(after);
            }
        }
    }

    pub(crate) fn revert_extras(&mut self, edit: &ExtrasEdit) {
        match edit {
            ExtrasEdit::Sheet { sheet, before, .. } => {
                Arc::make_mut(&mut self.extras.sheets)[*sheet] = (**before).clone();
            }
            ExtrasEdit::Charts { before, .. } => {
                self.extras.charts = Arc::clone(before);
            }
            ExtrasEdit::Book { before, .. } => {
                self.extras.restore(before);
            }
        }
    }

    // ---- 内部補助 ----

    pub(crate) fn update_sheet_extras(
        &mut self,
        sheet: usize,
        label: &'static str,
        mutate: impl FnOnce(&mut SheetExtras),
    ) -> Result<()> {
        let before = self.extras(sheet).clone();
        let mut after = before.clone();
        mutate(&mut after);
        if after == before {
            return Ok(());
        }
        let edit =
            Edit::Extras(ExtrasEdit::Sheet { sheet, before: before.into(), after: after.into() });
        self.perform_many(label, vec![edit])
    }

    pub(crate) fn perform_many(&mut self, label: &'static str, edits: Vec<Edit>) -> Result<()> {
        let has_cells =
            edits.iter().any(|edit| matches!(edit, Edit::Cells { .. } | Edit::Names { .. }));
        for (index, edit) in edits.iter().enumerate() {
            if let Err(error) = self.apply(edit) {
                for done in edits[..=index].iter().rev() {
                    let _ = self.revert(done);
                }
                if has_cells {
                    let _ = self.recalculate();
                }
                return Err(error);
            }
        }
        self.mark_unfit(&edits);
        self.history.push(Step::new(label, edits));
        if has_cells { self.recalculate() } else { Ok(()) }
    }

    fn rows_to_fit_after_load(&self) -> Vec<(usize, Vec<u32>)> {
        let mut result = Vec::new();
        for sheet in 0..self.sheets.len() {
            let style = self.style(sheet);
            if !style.has_wrap() {
                continue;
            }
            let sizes = self.sizes(sheet);
            let heights = sizes.heights();
            let mut rows = BTreeSet::new();
            if style.has_wide_wrap() {
                self.visit_rows(sheet, |row, used| {
                    if !sizes.is_manual_row(row)
                        && !heights.contains_key(&row)
                        && used.iter().any(|item| {
                            used_has_content(item) && style.get(Pos::new(row, item.column)).wrap
                        })
                    {
                        rows.insert(row);
                    }
                    true
                });
            } else {
                for (&pos, cell_style) in style.cell_styles() {
                    if !cell_style.wrap
                        || sizes.is_manual_row(pos.row)
                        || heights.contains_key(&pos.row)
                        || rows.contains(&pos.row)
                    {
                        continue;
                    }
                    if self.cell_has_content(sheet, pos) {
                        rows.insert(pos.row);
                    }
                }
                for (&row, row_style) in style.row_styles() {
                    if !row_style.wrap
                        || sizes.is_manual_row(row)
                        || heights.contains_key(&row)
                        || rows.contains(&row)
                    {
                        continue;
                    }
                    self.visit_row(sheet, row, |used| {
                        if used.iter().any(|item| {
                            used_has_content(item) && style.get(Pos::new(row, item.column)).wrap
                        }) {
                            rows.insert(row);
                        }
                    });
                }
            }
            if !rows.is_empty() {
                result.push((sheet, rows.into_iter().collect()));
            }
        }
        result
    }

    fn collect_extras_fit_rows(
        &self,
        sheet: usize,
        before: &SheetExtras,
        after: &SheetExtras,
        rows: &mut BTreeSet<u32>,
    ) {
        let style_changed = !before.style.same_styles(&after.style);
        let widths = changed_col_widths(&before.sizes, &after.sizes);
        let width_changed = !matches!(widths, ChangedWidths::None);
        if !style_changed && !width_changed {
            return;
        }
        if !before.style.has_wrap() && !after.style.has_wrap() {
            return;
        }
        let manual = self.sizes(sheet);

        if !style_changed {
            for (&pos, style) in after.style.cell_styles() {
                if style.wrap
                    && !manual.is_manual_row(pos.row)
                    && !rows.contains(&pos.row)
                    && before.sizes.col_width(pos.column) != after.sizes.col_width(pos.column)
                {
                    rows.insert(pos.row);
                }
            }
        } else {
            let mut check_cell = |pos: Pos| {
                if !manual.is_manual_row(pos.row)
                    && !rows.contains(&pos.row)
                    && cell_needs_fit(before, after, pos)
                {
                    rows.insert(pos.row);
                }
            };
            for &pos in before.style.cell_styles().keys() {
                check_cell(pos);
            }
            if !before.style.same_cell_map(&after.style) {
                for &pos in after.style.cell_styles().keys() {
                    check_cell(pos);
                }
            }
        }

        {
            let before_default = before.style.default_style();
            let after_default = after.style.default_style();
            let mut check_row = |row: u32| {
                if manual.is_manual_row(row) || rows.contains(&row) {
                    return;
                }
                let b_row = before.style.row_style(row);
                let a_row = after.style.row_style(row);
                if !b_row.is_some_and(|s| s.wrap) && !a_row.is_some_and(|s| s.wrap) {
                    return;
                }
                let b_base = b_row.unwrap_or(&before_default);
                let a_base = a_row.unwrap_or(&after_default);
                if b_base != a_base {
                    rows.insert(row);
                    return;
                }
                let col_hit = match &widths {
                    ChangedWidths::None => false,
                    ChangedWidths::All => true,
                    ChangedWidths::Cols(cols) => {
                        cols.iter().any(|&col| cell_needs_fit(before, after, Pos::new(row, col)))
                    }
                };
                if col_hit
                    || (b_row.is_some() != a_row.is_some()
                        && before
                            .style
                            .styled_columns()
                            .keys()
                            .chain(after.style.styled_columns().keys())
                            .any(|&col| cell_needs_fit(before, after, Pos::new(row, col))))
                {
                    rows.insert(row);
                }
            };
            for &row in before.style.row_styles().keys() {
                check_row(row);
            }
            if !before.style.same_row_map(&after.style) {
                for &row in after.style.row_styles().keys() {
                    check_row(row);
                }
            }
        }

        if before.style.has_wide_wrap() || after.style.has_wide_wrap() {
            self.visit_rows(sheet, |row, used| {
                if !manual.is_manual_row(row)
                    && !rows.contains(&row)
                    && used.iter().any(|item| {
                        used_has_content(item)
                            && cell_needs_fit(before, after, Pos::new(row, item.column))
                    })
                {
                    rows.insert(row);
                }
                true
            });
        }
    }

    fn cell_has_content(&self, sheet: usize, at: Pos) -> bool {
        self.value(sheet, at) != Value::Empty || self.cell(sheet, at).content != Content::Empty
    }

    pub(crate) fn validated_changes(
        &self,
        sheet: usize,
        cells: Vec<(Pos, Cell)>,
    ) -> Result<Vec<Change>> {
        self.data(sheet)?;
        for (at, cell) in &cells {
            if !at.is_valid() {
                return Err(EditError::OutOfRange);
            }
            if let Content::Formula(text) = &cell.content {
                let tree = check_formula(text)?;
                self.check_references(&tree)?;
                if let Some(message) = crate::arguments::refused(&tree) {
                    return Err(EditError::Formula { message, position: None });
                }
            }
        }
        // 同じセルが2度あれば、後のものを使う。
        let cells: BTreeMap<Pos, Cell> = cells.into_iter().collect();
        Ok(cells
            .into_iter()
            .map(|(at, after)| Change { at, before: self.cell(sheet, at), after })
            .filter(|change| change.before != change.after)
            .collect())
    }

    pub(crate) fn non_empty_in_area_except(
        &self,
        sheet: usize,
        area: Area,
        keep: Pos,
    ) -> Vec<(Pos, Cell)> {
        let mut found: BTreeMap<Pos, Cell> = BTreeMap::new();
        self.visit_rows(sheet, |row, used| {
            if row < area.first.row {
                return true;
            }
            if row > area.last.row {
                return false;
            }
            for item in used {
                if !(area.first.column..=area.last.column).contains(&item.column) {
                    continue;
                }
                let at = Pos::new(row, item.column);
                if at != keep && item.cell.content != Content::Empty {
                    found.insert(at, item.cell.clone());
                }
            }
            true
        });
        for (at, _) in self.kept(sheet) {
            if at != keep && area.contains(at) {
                found.entry(at).or_insert_with(|| self.cell(sheet, at));
            }
        }
        found.into_iter().collect()
    }

    fn check_chart_sheets(&self, chart: &Chart) -> Result<()> {
        self.data(chart.sheet)?;
        if !chart.placement.anchor.is_valid() {
            return Err(EditError::OutOfRange);
        }
        for series in &chart.series {
            if let Some(chart::SeriesName::Cell(sheet, pos)) = series.name {
                self.data(sheet)?;
                if !pos.is_valid() {
                    return Err(EditError::OutOfRange);
                }
            }
            for (sheet, area) in
                [series.categories, series.values, series.x_values].into_iter().flatten()
            {
                self.data(sheet)?;
                if normalize_area(area).is_none() {
                    return Err(EditError::OutOfRange);
                }
            }
        }
        Ok(())
    }
}

/// 高さを合わせる行。シートごとに持つ。
pub(crate) type Unfit = BTreeMap<usize, BTreeSet<u32>>;

fn move_unfit(found: &mut Unfit, change: &Structure) {
    let mut move_rows = |sheet: usize, moved: &dyn Fn(u32) -> Option<u32>| {
        if let Some(rows) = found.get_mut(&sheet) {
            *rows = rows.iter().filter_map(|row| moved(*row)).collect();
        }
    };
    match *change {
        Structure::Insert { sheet, axis: Axis::Rows, at, count } => move_rows(sheet, &|row| {
            let row = if row < at { row } else { row.checked_add(count)? };
            (row <= MAX_ROWS).then_some(row)
        }),
        Structure::Delete { sheet, axis: Axis::Rows, at, count } => move_rows(sheet, &|row| {
            if row < at { Some(row) } else { (row - at >= count).then(|| row - count) }
        }),
        Structure::AddSheet { index, .. } => {
            *found = std::mem::take(found)
                .into_iter()
                .map(|(sheet, rows)| (sheet + usize::from(sheet >= index), rows))
                .collect();
        }
        Structure::DeleteSheet { index } => {
            found.remove(&index);
            *found = std::mem::take(found)
                .into_iter()
                .map(|(sheet, rows)| (sheet - usize::from(sheet > index), rows))
                .collect();
        }
        Structure::MoveSheet { from, to } => {
            *found = std::mem::take(found)
                .into_iter()
                .map(|(sheet, rows)| {
                    let without = sheet - usize::from(sheet > from);
                    let place =
                        if sheet == from { to } else { without + usize::from(without >= to) };
                    (place, rows)
                })
                .collect();
        }
        _ => {}
    }
}

enum ChangedWidths {
    None,
    All,
    Cols(Vec<u32>),
}

fn changed_col_widths(before: &Sizes, after: &Sizes) -> ChangedWidths {
    if before.same_col_widths(after) {
        return ChangedWidths::None;
    }
    if before.default_width() != after.default_width() {
        return ChangedWidths::All;
    }
    let mut cols: Vec<u32> = before
        .widths()
        .keys()
        .chain(after.widths().keys())
        .chain(before.hidden_columns())
        .chain(after.hidden_columns())
        .copied()
        .filter(|&col| before.col_width(col) != after.col_width(col))
        .collect();
    cols.sort_unstable();
    cols.dedup();
    if cols.is_empty() { ChangedWidths::None } else { ChangedWidths::Cols(cols) }
}

fn cell_needs_fit(before: &SheetExtras, after: &SheetExtras, pos: Pos) -> bool {
    let bs = before.style.get(pos);
    let as_ = after.style.get(pos);
    if !bs.wrap && !as_.wrap {
        return false;
    }
    (!Arc::ptr_eq(&bs, &as_) && bs != as_)
        || before.sizes.col_width(pos.column) != after.sizes.col_width(pos.column)
}

fn used_has_content(used: &Used) -> bool {
    used.cell.content != Content::Empty
        || used.result.as_ref().is_some_and(|value| *value != Value::Empty)
}

fn check_condition_rule(rule: &condition::Rule) -> Result<()> {
    if rule.areas.is_empty() || rule.areas.iter().any(|&area| normalize_area(area).is_none()) {
        return Err(EditError::OutOfRange);
    }
    Ok(())
}

fn full_patch(style: &CellStyle) -> StylePatch {
    StylePatch {
        font_name: Some(Arc::clone(&style.font_name)),
        font_size: Some(style.font_size),
        bold: Some(style.bold),
        italic: Some(style.italic),
        underline: Some(style.underline),
        strikethrough: Some(style.strikethrough),
        text_color: Some(style.text_color),
        fill: Some(style.fill),
        border_top: Some(style.borders.top),
        border_bottom: Some(style.borders.bottom),
        border_left: Some(style.borders.left),
        border_right: Some(style.borders.right),
        horizontal: Some(style.horizontal),
        vertical: Some(style.vertical),
        wrap: Some(style.wrap),
        indent: Some(style.indent),
    }
}

/// 並べ替えの計画に沿って、セルの書式を行ごと移動する。
fn permute_notes(extras: &mut SheetExtras, plan: &sort::Plan) {
    if !extras.notes.is_empty() {
        note::permute(Arc::make_mut(&mut extras.notes), plan.area, |row| plan.source_row(row));
    }
}

fn permute_styles(before: &StyleSheet, after: &mut StyleSheet, planned: &sort::Plan) {
    if before.is_empty() {
        return;
    }
    let area = planned.area;
    let (r1, r2) = (area.first.row, area.last.row);
    let (c1, c2) = (area.first.column, area.last.column);
    let total_cells = u64::from(r2 - r1 + 1).saturating_mul(u64::from(c2 - c1 + 1));

    let mut copy_row = |src: u32, dest: u32| {
        for col in c1..=c2 {
            let src_style = before.get(Pos::new(src, col));
            let dst_style = before.get(Pos::new(dest, col));
            if !Arc::ptr_eq(&src_style, &dst_style) && src_style != dst_style {
                after.apply(Area::cell(Pos::new(dest, col)), &full_patch(&src_style));
            }
        }
    };

    if total_cells <= FULL_STYLE_SORT_LIMIT {
        for dest in r1..=r2 {
            let src = planned.source_row(dest);
            if src != dest {
                copy_row(src, dest);
            }
        }
    } else {
        for &(src, dest) in &planned.moves {
            copy_row(src, dest);
        }
    }
}

/// 構造変更1回分をブック全体の付加情報へ反映した新しいスナップショットを作る。
fn apply_structure_to_snapshot(
    before: &BookSnapshot,
    names_before: &[String],
    structure: &Structure,
) -> BookSnapshot {
    let mut layout = Layout::new(names_before.iter().cloned());
    layout.apply(structure);

    let mut sheets = (*before.sheets).clone();
    let mut charts = (*before.charts).clone();

    match structure {
        Structure::Insert { sheet, axis, at, count } => {
            if let Some(target) = sheets.get_mut(*sheet) {
                target.style.insert_lines(*axis, *at, *count);
                target.merges.insert_lines(*axis, *at, *count);
                if let Some(filter) = &mut target.filter
                    && !Arc::make_mut(filter).insert_lines(*axis, *at, *count)
                {
                    target.filter = None;
                }
                target.frozen.insert_lines(*axis, *at, *count);
                target.sizes.insert_lines(*axis, *at, *count);
                if !target.notes.is_empty() {
                    note::insert_lines(Arc::make_mut(&mut target.notes), *axis, *at, *count);
                }
                if !target.tables.is_empty() {
                    table::insert_lines(Arc::make_mut(&mut target.tables), *axis, *at, *count);
                }
                Arc::make_mut(&mut target.print).insert_lines(*axis, *at, *count);
                if !target.figures.is_empty() {
                    let figures = Arc::make_mut(&mut target.figures);
                    figure::insert_lines(figures, *axis, *at, *count);
                }
                if !target.pivots.is_empty() {
                    let moved = |area| layout.area(*sheet, area);
                    pivot::move_lines(Arc::make_mut(&mut target.pivots), moved);
                }
                if !target.conditions.is_empty() {
                    condition::insert_lines(
                        Arc::make_mut(&mut target.conditions),
                        *axis,
                        *at,
                        *count,
                    );
                }
                if !target.validations.entries().is_empty() {
                    Arc::make_mut(&mut target.validations).insert_lines(*axis, *at, *count);
                }
            }
            let target_name = names_before.get(*sheet).map(String::as_str);
            for extras in &mut sheets {
                rewrite_qualified_conditions(extras, &layout);
                rewrite_qualified_validations(extras, &layout, |source| {
                    if let ListSource::Range { sheet: Some(name), area } = source
                        && target_name.is_some_and(|t| same_name(name, t))
                    {
                        let moved =
                            normalize_area(*area).and_then(|norm| layout.area(*sheet, norm));
                        match moved {
                            Some(next) => *area = next,
                            None => *source = ListSource::Invalid,
                        }
                    }
                });
            }
            if let Some(name) = target_name {
                pivot::move_sources(&mut sheets, |s| pivot::moved_source(s, &layout, *sheet, name));
            }
            for entry in &mut charts {
                entry.chart.insert_lines(*sheet, *axis, *at, *count);
            }
        }
        Structure::Delete { sheet, axis, at, count } => {
            if let Some(target) = sheets.get_mut(*sheet) {
                target.style.delete_lines(*axis, *at, *count);
                target.merges.delete_lines(*axis, *at, *count);
                if let Some(filter) = &mut target.filter
                    && !Arc::make_mut(filter).delete_lines(*axis, *at, *count)
                {
                    target.filter = None;
                }
                target.frozen.delete_lines(*axis, *at, *count);
                target.sizes.delete_lines(*axis, *at, *count);
                if !target.notes.is_empty() {
                    note::delete_lines(Arc::make_mut(&mut target.notes), *axis, *at, *count);
                }
                if !target.tables.is_empty() {
                    table::delete_lines(Arc::make_mut(&mut target.tables), *axis, *at, *count);
                }
                Arc::make_mut(&mut target.print).delete_lines(*axis, *at, *count);
                if !target.figures.is_empty() {
                    let figures = Arc::make_mut(&mut target.figures);
                    figure::delete_lines(figures, *axis, *at, *count);
                }
                if !target.pivots.is_empty() {
                    let moved = |area| layout.area(*sheet, area);
                    pivot::move_lines(Arc::make_mut(&mut target.pivots), moved);
                }
                if !target.conditions.is_empty() {
                    condition::delete_lines(
                        Arc::make_mut(&mut target.conditions),
                        *axis,
                        *at,
                        *count,
                    );
                }
                if !target.validations.entries().is_empty() {
                    Arc::make_mut(&mut target.validations).delete_lines(*axis, *at, *count);
                }
            }
            let target_name = names_before.get(*sheet).map(String::as_str);
            for extras in &mut sheets {
                rewrite_qualified_conditions(extras, &layout);
                rewrite_qualified_validations(extras, &layout, |source| {
                    if let ListSource::Range { sheet: Some(name), area } = source
                        && target_name.is_some_and(|t| same_name(name, t))
                    {
                        let moved =
                            normalize_area(*area).and_then(|norm| layout.area(*sheet, norm));
                        match moved {
                            Some(next) => *area = next,
                            None => *source = ListSource::Invalid,
                        }
                    }
                });
            }
            if let Some(name) = target_name {
                pivot::move_sources(&mut sheets, |s| pivot::moved_source(s, &layout, *sheet, name));
            }
            for entry in &mut charts {
                entry.chart.delete_lines(*sheet, *axis, *at, *count);
            }
        }
        Structure::AddSheet { index, .. } => {
            let new = sheets.first().map_or_else(SheetExtras::new, SheetExtras::blank_like);
            sheets.insert(*index, new);
            for entry in &mut charts {
                entry.chart.add_sheet(*index);
            }
        }
        Structure::DeleteSheet { index } => {
            let deleted_name = names_before.get(*index).map(String::as_str);
            if *index < sheets.len() {
                sheets.remove(*index);
            }
            for extras in &mut sheets {
                rewrite_qualified_conditions(extras, &layout);
                rewrite_qualified_validations(extras, &layout, |source| {
                    if let ListSource::Range { sheet: Some(name), .. } = source
                        && deleted_name.is_some_and(|d| same_name(name, d))
                    {
                        *source = ListSource::Invalid;
                    }
                });
            }
            pivot::move_sources(&mut sheets, |source| {
                if let Source::Area { sheet, .. } = source
                    && deleted_name.is_some_and(|name| same_name(name, sheet))
                {
                    *source = Source::Lost;
                }
            });
            charts.retain_mut(|entry| entry.chart.delete_sheet(*index));
        }
        Structure::RenameSheet { index, name: new_name } => {
            let old_name = names_before.get(*index).map(String::as_str);
            for extras in &mut sheets {
                rewrite_qualified_conditions(extras, &layout);
                rewrite_qualified_validations(extras, &layout, |source| {
                    if let ListSource::Range { sheet: Some(name), .. } = source
                        && old_name.is_some_and(|old| same_name(name, old))
                    {
                        *name = new_name.clone();
                    }
                });
            }
            pivot::move_sources(&mut sheets, |source| {
                if let Source::Area { sheet, .. } = source
                    && old_name.is_some_and(|old| same_name(sheet, old))
                {
                    *sheet = new_name.clone();
                }
            });
        }
        Structure::MoveSheet { from, to } => {
            if *from < sheets.len() && *to < sheets.len() {
                let moved = sheets.remove(*from);
                sheets.insert(*to, moved);
            }
            for entry in &mut charts {
                entry.chart.move_sheet(*from, *to);
            }
        }
    }

    let next_sheets =
        if sheets == *before.sheets { Arc::clone(&before.sheets) } else { Arc::new(sheets) };
    let next_charts =
        if charts == *before.charts { Arc::clone(&before.charts) } else { Arc::new(charts) };
    BookSnapshot { sheets: next_sheets, charts: next_charts }
}

/// 条件付き書式の数式のうち、シート名つきの参照だけを書き換える。
fn rewrite_qualified_conditions(extras: &mut SheetExtras, layout: &Layout) {
    if extras.conditions.is_empty() {
        return;
    }
    let changed = extras.conditions.iter().any(|rule| match &rule.kind {
        condition::RuleKind::Format { condition: condition::Condition::Formula(text), .. } => {
            layout.formula(text, None) != *text
        }
        _ => false,
    });
    if !changed {
        return;
    }
    for rule in Arc::make_mut(&mut extras.conditions) {
        if let condition::RuleKind::Format {
            condition: condition::Condition::Formula(text), ..
        } = &mut rule.kind
        {
            *text = layout.formula(text, None);
        }
    }
}

/// 入力規則のうち、シート名つきの数式参照と一覧範囲を書き換える。
fn rewrite_qualified_validations(
    extras: &mut SheetExtras,
    layout: &Layout,
    mut update_list: impl FnMut(&mut ListSource),
) {
    let entries = extras.validations.entries();
    if entries.is_empty() {
        return;
    }
    let mut updated = Vec::with_capacity(entries.len());
    let mut changed = false;
    for entry in entries {
        let mut rule = entry.rule.clone();
        match &mut rule.kind {
            validation::Kind::Formula(text) => {
                let next = layout.formula(text, None);
                if next != *text {
                    *text = next;
                    changed = true;
                }
            }
            validation::Kind::List(source) => {
                let before = source.clone();
                update_list(source);
                if *source != before {
                    changed = true;
                }
            }
            _ => {}
        }
        updated.push((entry.origin(), entry.areas.clone(), rule));
    }
    if !changed {
        return;
    }
    let mut rebuilt = validation::Rules::new();
    for (old_origin, areas, rule) in updated {
        for area in areas {
            let mut part = rule.clone();
            if let (Some(from), validation::Kind::Formula(text)) = (old_origin, &mut part.kind)
                && from != area.first
            {
                *text = refs::translate(text, from, area.first);
            }
            rebuilt.set(area, part);
        }
    }
    extras.validations = Arc::new(rebuilt);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::Color;
    use crate::value::Value;

    #[test]
    fn frozen_insert_and_delete_boundaries() {
        let mut frozen = Frozen::new(3, 2);
        // 固定範囲の後ろへの挿入では増えない。
        frozen.insert_lines(Axis::Rows, 4, 2);
        assert_eq!(frozen, Frozen::new(3, 2));
        // 固定範囲内への挿入では増える。
        frozen.insert_lines(Axis::Rows, 2, 2);
        assert_eq!(frozen, Frozen::new(5, 2));
        // 一部削除。
        frozen.delete_lines(Axis::Rows, 4, 5);
        assert_eq!(frozen, Frozen::new(3, 2));
        // 全削除で0になる。
        frozen.delete_lines(Axis::Columns, 1, 2);
        assert_eq!(frozen, Frozen::new(3, 0));
    }

    #[test]
    fn revision_tracks_undo_redo_and_branching() {
        let mut book = Book::new();
        let r0 = book.revision();
        book.type_text(0, Pos::new(1, 1), "10").unwrap();
        let r1 = book.revision();
        assert_ne!(r0, r1);
        // 何も変わらない操作では版番号が変わらない。
        book.type_text(0, Pos::new(1, 1), "10").unwrap();
        assert_eq!(book.revision(), r1);

        book.apply_style(
            0,
            Area::cell(Pos::new(1, 1)),
            &StylePatch { bold: Some(true), ..Default::default() },
        )
        .unwrap();
        let r2 = book.revision();
        assert_ne!(r2, r1);
        // 同じ書式をもう一度当てても変わらない。
        book.apply_style(
            0,
            Area::cell(Pos::new(1, 1)),
            &StylePatch { bold: Some(true), ..Default::default() },
        )
        .unwrap();
        assert_eq!(book.revision(), r2);

        book.undo().unwrap();
        assert_eq!(book.revision(), r1);
        book.undo().unwrap();
        assert_eq!(book.revision(), r0);
        book.redo().unwrap();
        assert_eq!(book.revision(), r1);

        // 枝分かれすると、前の r2 は二度と現れない。
        book.set_frozen(0, Frozen::new(1, 0)).unwrap();
        let r3 = book.revision();
        assert_ne!(r3, r2);
        assert_ne!(r3, r1);
        assert_ne!(r3, r0);
        assert_eq!(book.redo().unwrap(), None);
        book.undo().unwrap();
        assert_eq!(book.revision(), r1);
        book.redo().unwrap();
        assert_eq!(book.revision(), r3);
    }

    #[test]
    fn sheet_extras_clone_is_cheap_and_independent() {
        let mut book = Book::new();
        book.apply_style(
            0,
            Area::cell(Pos::new(1, 1)),
            &StylePatch { fill: Some(Some(Color::new(10, 20, 30))), ..Default::default() },
        )
        .unwrap();
        let snap = book.extras(0).clone();
        book.apply_style(
            0,
            Area::cell(Pos::new(1, 1)),
            &StylePatch { fill: Some(None), ..Default::default() },
        )
        .unwrap();
        assert_eq!(snap.style().get(Pos::new(1, 1)).fill, Some(Color::new(10, 20, 30)));
        assert_eq!(book.style(0).get(Pos::new(1, 1)).fill, None);
        assert_eq!(book.value(99, Pos::new(1, 1)), Value::Empty);
        assert!(book.extras(99).is_empty());
    }

    fn pos(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    fn area(text: &str) -> Area {
        Area::parse(text).unwrap()
    }

    fn sheet_snapshot(book: &Book, sheet: usize) -> (u64, Vec<(Pos, Cell, Value)>, SheetExtras) {
        let mut cells = Vec::new();
        book.visit_rows(sheet, |row, used| {
            for item in used {
                let at = Pos::new(row, item.column);
                cells.push((at, item.cell.clone(), book.value(sheet, at)));
            }
            true
        });
        (book.revision(), cells, book.extras(sheet).clone())
    }

    #[test]
    fn sort_merged_handles_vertical_horizontal_rect_formulas_styles_and_undo() {
        let mut book = Book::new();
        // 見出し（1行目）＋データ（2〜5行目）。
        // A2:B3 は四角結合（値 "B"）、A4:B4 は横結合（値 "A"）、A5:B5 は結合なし。
        // C列は数値、D列は数式（相対参照）。
        book.set_cells(
            0,
            "準備",
            vec![
                (pos("A1"), Cell::from(Content::Text("区分".into()))),
                (pos("C1"), Cell::from(Content::Text("順".into()))),
                (pos("D1"), Cell::from(Content::Text("式".into()))),
                (pos("A2"), Cell::from(Content::Text("B".into()))),
                (pos("C2"), Cell::from(Content::Number(30.0))),
                (pos("D2"), Cell::from(Content::Formula("=C2*10".into()))),
                (pos("C3"), Cell::from(Content::Number(10.0))),
                (pos("D3"), Cell::from(Content::Formula("=C3*10".into()))),
                (pos("A4"), Cell::from(Content::Text("A".into()))),
                (pos("C4"), Cell::from(Content::Number(20.0))),
                (pos("D4"), Cell::from(Content::Formula("=C4*10".into()))),
                (pos("A5"), Cell::from(Content::Text("C".into()))),
                (pos("B5"), Cell::from(Content::Text("単独".into()))),
                (pos("C5"), Cell::from(Content::Number(40.0))),
                (pos("D5"), Cell::from(Content::Formula("=C5*10".into()))),
            ],
        )
        .unwrap();
        book.merge_cells(0, area("A1:B1")).unwrap();
        book.merge_cells(0, area("A2:B3")).unwrap();
        book.merge_cells(0, area("A4:B4")).unwrap();
        let red = Color::new(255, 0, 0);
        let green = Color::new(0, 200, 0);
        book.apply_style(
            0,
            area("C3:C3"),
            &StylePatch { fill: Some(Some(green)), ..Default::default() },
        )
        .unwrap();
        book.apply_style(
            0,
            area("C4:C4"),
            &StylePatch { fill: Some(Some(red)), ..Default::default() },
        )
        .unwrap();

        let note = Note { text: "メモ".into(), ..Note::default() };
        book.set_note(0, pos("C4"), Some(note)).unwrap();

        let opts = sort::Options { has_header: true, case_sensitive: false };
        let before = sheet_snapshot(&book, 0);

        // 1) A列昇順・C列昇順：A4:B4("A") → A2:B3("B", 10, 30) → A5("C")。結合は壊れない。
        let keys_keep = [
            sort::Key { column: 1, order: sort::Order::Ascending },
            sort::Key { column: 3, order: sort::Order::Ascending },
        ];
        let breaks_keep = book.sort_breaks(0, area("A1:D5"), &keys_keep, opts).unwrap();
        assert!(breaks_keep.is_empty());
        book.sort_merged(0, area("A1:D5"), &keys_keep, opts).unwrap();
        assert_eq!(book.undo_label(), Some("並べ替え"));
        assert_eq!(book.merges(0).all(), &[area("A1:B1"), area("A2:B2"), area("A3:B4")]);
        assert_eq!(book.value(0, pos("A2")), Value::Text("A".into()));
        assert_eq!(book.value(0, pos("B2")), Value::Empty);
        assert_eq!(book.value(0, pos("A3")), Value::Text("B".into()));
        assert_eq!(book.value(0, pos("A4")), Value::Empty);
        assert_eq!(book.value(0, pos("C3")), Value::Number(10.0));
        assert_eq!(book.value(0, pos("C4")), Value::Number(30.0));
        assert_eq!(book.style(0).get(pos("C2")).fill, Some(red));
        assert_eq!(book.style(0).get(pos("C3")).fill, Some(green));
        assert!(book.notes(0).keys().eq([&pos("C2")]));
        assert_eq!(book.formula(0, pos("D3")).as_deref(), Some("=C3*10"));
        assert_eq!(book.value(0, pos("D3")), Value::Number(100.0));
        let after_keep = sheet_snapshot(&book, 0);

        // 1回の「元に戻す」「やり直す」で値・結合・書式とも完全に戻る。
        book.undo().unwrap();
        assert_eq!(sheet_snapshot(&book, 0), before);
        book.redo().unwrap();
        assert_eq!(sheet_snapshot(&book, 0), after_keep);
        book.undo().unwrap();

        // 2) C列昇順：A2:B3 の2行（C=30, 10）が 2行目と4行目に離れる。
        let keys_split = [sort::Key { column: 3, order: sort::Order::Ascending }];
        let breaks_split = book.sort_breaks(0, area("A1:D5"), &keys_split, opts).unwrap();
        assert_eq!(breaks_split, vec![area("A2:B3")]);
        book.sort_merged(0, area("A1:D5"), &keys_split, opts).unwrap();
        // 四角結合 A2:B3 は1行ずつに割れて横結合 A2:B2 と A4:B4 になり、それぞれ左上に "B" が入る。
        assert_eq!(
            book.merges(0).all(),
            &[area("A1:B1"), area("A2:B2"), area("A3:B3"), area("A4:B4")]
        );
        assert_eq!(book.value(0, pos("A2")), Value::Text("B".into()));
        assert_eq!(book.value(0, pos("B2")), Value::Empty);
        assert_eq!(book.value(0, pos("A3")), Value::Text("A".into()));
        assert_eq!(book.value(0, pos("A4")), Value::Text("B".into()));
        assert_eq!(book.value(0, pos("B4")), Value::Empty);
        assert_eq!(book.value(0, pos("A5")), Value::Text("C".into()));
        assert_eq!(book.value(0, pos("B5")), Value::Text("単独".into()));
        assert_eq!(book.value(0, pos("D2")), Value::Number(100.0));
        assert_eq!(book.value(0, pos("D4")), Value::Number(300.0));

        // 降順も確認。
        let keys_desc = [sort::Key { column: 3, order: sort::Order::Descending }];
        book.sort_merged(0, area("A1:D5"), &keys_desc, opts).unwrap();
        assert_eq!(book.value(0, pos("C2")), Value::Number(40.0));
        assert_eq!(book.value(0, pos("C5")), Value::Number(10.0));

        book.undo().unwrap();
        book.undo().unwrap();
        assert_eq!(sheet_snapshot(&book, 0), before);
    }

    #[test]
    fn sort_merged_formula_in_merge_and_random_tables_preserve_multiset_and_undo() {
        // 結合の左上が数式の場合：分かれた先のそれぞれの左上に参照をずらして入る。
        let mut fbook = Book::new();
        fbook.type_text(0, pos("A1"), "=B1*2").unwrap();
        fbook.type_text(0, pos("B1"), "30").unwrap();
        fbook.type_text(0, pos("B2"), "10").unwrap();
        fbook.type_text(0, pos("A3"), "=B3*2").unwrap();
        fbook.type_text(0, pos("B3"), "20").unwrap();
        fbook.merge_cells(0, area("A1:A2")).unwrap();

        let keys = [sort::Key { column: 2, order: sort::Order::Ascending }];
        assert_eq!(
            fbook.sort_breaks(0, area("A1:B3"), &keys, sort::Options::default()).unwrap(),
            vec![area("A1:A2")]
        );
        fbook.sort_merged(0, area("A1:B3"), &keys, sort::Options::default()).unwrap();
        assert!(fbook.merges(0).is_empty());
        assert_eq!(fbook.formula(0, pos("A1")).as_deref(), Some("=B1*2"));
        assert_eq!(fbook.value(0, pos("A1")), Value::Number(20.0));
        assert_eq!(fbook.formula(0, pos("A2")).as_deref(), Some("=B2*2"));
        assert_eq!(fbook.value(0, pos("A2")), Value::Number(40.0));
        assert_eq!(fbook.formula(0, pos("A3")).as_deref(), Some("=B3*2"));
        assert_eq!(fbook.value(0, pos("A3")), Value::Number(60.0));

        // 乱数の表：結合を含む様々な表で「値の集まりが保たれる・元に戻すと等しい・breaks が実結果と一致」。
        let logical_rows = |book: &Book, r1: u32, r2: u32, c1: u32, c2: u32| -> Vec<Vec<String>> {
            let merges = book.merges(0);
            let mut rows: Vec<Vec<String>> = (r1..=r2)
                .map(|r| {
                    (c1..=c2)
                        .map(|c| {
                            let at = Pos::new(r, c);
                            let origin = merges.find(at).map_or(at, |m| m.first);
                            format!("{:?}", book.value(0, origin))
                        })
                        .collect()
                })
                .collect();
            rows.sort();
            rows
        };

        for seed in 1u64..=25 {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x517C_C1B7;
            let mut next = |limit: u32| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state % u64::from(limit)) as u32
            };

            let mut book = Book::new();
            let has_header = next(2) == 1;
            let data_first = if has_header { 2u32 } else { 1u32 };
            let rows = 8u32;
            let cols = 4u32;
            if has_header {
                for c in 1..=cols {
                    book.type_text(0, Pos::new(1, c), &format!("H{c}")).unwrap();
                }
            }
            // 重ならない縦・横・四角の結合をランダムに配置。
            for _ in 0..5 {
                let r1 = data_first + next(rows - data_first + 1);
                let c1 = 1 + next(cols);
                let r2 = (r1 + next(3)).min(rows);
                let c2 = (c1 + next(2)).min(cols);
                let m = Area { first: Pos::new(r1, c1), last: Pos::new(r2, c2) };
                if m.first != m.last {
                    let _ = book.merge_cells(0, m);
                }
            }
            // 結合の左上と非結合セルにランダムな値・書式を入れる。
            for r in data_first..=rows {
                for c in 1..=cols {
                    let at = Pos::new(r, c);
                    if let Some(m) = book.merges(0).find(at)
                        && m.first != at
                    {
                        continue;
                    }
                    match next(5) {
                        0 => {}
                        1..=2 => {
                            let v = next(6);
                            book.type_text(0, at, &v.to_string()).unwrap();
                        }
                        _ => {
                            let tag = format!("k{}", next(4));
                            book.type_text(0, at, &tag).unwrap();
                        }
                    }
                }
                let tone = (next(200) + 20) as u8;
                book.apply_style(
                    0,
                    Area { first: Pos::new(r, 1), last: Pos::new(r, cols) },
                    &StylePatch {
                        fill: Some(Some(Color::new(tone, tone, 240))),
                        ..Default::default()
                    },
                )
                .unwrap();
            }

            let target = Area { first: Pos::new(1, 1), last: Pos::new(rows, cols) };
            let k1 = sort::Key {
                column: 1 + next(cols),
                order: if next(2) == 0 { sort::Order::Ascending } else { sort::Order::Descending },
            };
            let k2 = sort::Key {
                column: 1 + next(cols),
                order: if next(2) == 0 { sort::Order::Ascending } else { sort::Order::Descending },
            };
            let keys: Vec<sort::Key> = if next(2) == 0 { vec![k1] } else { vec![k1, k2] };
            let opts = sort::Options { has_header, case_sensitive: next(2) == 1 };

            let before_snap = sheet_snapshot(&book, 0);
            let before_multiset = logical_rows(&book, data_first, rows, 1, cols);
            let before_shapes: Vec<(u32, u32)> = {
                let mut v: Vec<(u32, u32)> = book
                    .merges(0)
                    .all()
                    .iter()
                    .map(|m| (m.last.row - m.first.row + 1, m.last.column - m.first.column + 1))
                    .collect();
                v.sort();
                v
            };

            let breaks = book.sort_breaks(0, target, &keys, opts).unwrap();
            book.sort_merged(0, target, &keys, opts).unwrap();

            // 1) 行ごとの論理値の集まり（マルチセット）が保たれる。
            assert_eq!(
                logical_rows(&book, data_first, rows, 1, cols),
                before_multiset,
                "seed={seed}"
            );
            // 2) 結合の非左上セルはすべて空。
            for &m in book.merges(0).all() {
                for r in m.first.row..=m.last.row {
                    for c in m.first.column..=m.last.column {
                        let at = Pos::new(r, c);
                        if at != m.first {
                            assert_eq!(book.value(0, at), Value::Empty, "seed={seed} at={at}");
                        }
                    }
                }
            }
            // 3) breaks が空なら元の結合の形（高さ・幅）の集まりと一致、非空なら異なる。
            let after_shapes: Vec<(u32, u32)> = {
                let mut v: Vec<(u32, u32)> = book
                    .merges(0)
                    .all()
                    .iter()
                    .map(|m| (m.last.row - m.first.row + 1, m.last.column - m.first.column + 1))
                    .collect();
                v.sort();
                v
            };
            if breaks.is_empty() {
                assert_eq!(after_shapes, before_shapes, "seed={seed}");
            } else {
                assert_ne!(after_shapes, before_shapes, "seed={seed}");
            }

            // 4) 1回の元に戻すで完全に戻り、やり直すで並べ替え後に戻る。
            let after_snap = sheet_snapshot(&book, 0);
            if after_snap != before_snap {
                book.undo().unwrap();
                assert_eq!(sheet_snapshot(&book, 0), before_snap, "seed={seed}");
                book.redo().unwrap();
                assert_eq!(sheet_snapshot(&book, 0), after_snap, "seed={seed}");
            }
        }
    }
}
